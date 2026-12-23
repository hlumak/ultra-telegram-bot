//! What Трохим can see of a message. The model that speaks for him takes
//! pictures only, so a video is shown to him as a few of its frames.

use std::io;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use frankenstein::stickers::Sticker;
use frankenstein::types::{Message, PhotoSize};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt;
use tracing::debug;

use crate::app::App;
use crate::drawings;
use crate::frames::{frames, of_sticker};
use crate::telegram::fetch;

/// The side a photo needs to be seen well. A picture costs a token for every
/// 784 pixels or so, so a larger one is only dearer.
const ENOUGH: u32 = 1000;
/// The Bot API gives out no larger files.
const MOST_BYTES: u64 = 20 * 1024 * 1024;
/// How long to wait for a picture, which is small ...
const PICTURE_TIMEOUT: Duration = Duration::from_secs(10);
/// ... and for a file that may be as large as they get.
const FILE_TIMEOUT: Duration = Duration::from_secs(15);
/// Telegram does not say how long a video sent as a document is. This is a
/// guess, in seconds: a shorter one just gives fewer frames.
const UNTOLD_DURATION: u32 = 20;
/// A sticker is drawn in a fraction of a second. One that takes longer than
/// this is seen by its preview.
const DRAWING_TIMEOUT: Duration = Duration::from_secs(10);

/// A picture the Messages API takes.
#[derive(Debug, PartialEq)]
pub struct Picture {
    pub media_type: &'static str,
    pub bytes: Vec<u8>,
}

impl Picture {
    /// `None` if `bytes` are not a picture the API takes.
    fn new(bytes: Vec<u8>) -> Option<Self> {
        let Some(media_type) = media_type(&bytes) else {
            debug!("not a picture the model takes");
            return None;
        };
        Some(Self { media_type, bytes })
    }

    /// The picture as a block of a message to the model.
    pub fn block(&self) -> Value {
        json!({"type": "image", "source": {
            "type": "base64",
            "media_type": self.media_type,
            "data": STANDARD.encode(&self.bytes),
        }})
    }
}

/// A file that `ffmpeg` is needed to look at.
struct Film<'a> {
    file_id: &'a str,
    /// Not always told by Telegram.
    bytes: Option<u64>,
    /// In seconds; a still picture has none.
    duration: u32,
    /// A small picture of it that Telegram made.
    thumbnail: Option<&'a PhotoSize>,
}

/// What can be seen in `message`; empty when nothing can.
pub async fn of(app: &App, message: &Message) -> Vec<Picture> {
    let seen = if let Some(sticker) = &message.sticker {
        in_motion(app, sticker).await
    } else if let Some(film) = film(message) {
        watched(app, &film).await
    } else {
        Vec::new()
    };
    if !seen.is_empty() {
        return seen;
    }
    match still(message) {
        Some(file_id) => looked_at(app, file_id).await.into_iter().collect(),
        None => Vec::new(),
    }
}

/// The file in `message` that takes `ffmpeg` to look at, if it holds one.
fn film(message: &Message) -> Option<Film<'_>> {
    // An animation comes with a document that describes it once more.
    if let Some(animation) = &message.animation {
        return Some(Film {
            file_id: &animation.file_id,
            bytes: animation.file_size,
            duration: animation.duration,
            thumbnail: animation.thumbnail.as_ref(),
        });
    }
    if let Some(video) = &message.video {
        return Some(Film {
            file_id: &video.file_id,
            bytes: video.file_size,
            duration: video.duration,
            thumbnail: video.thumbnail.as_ref(),
        });
    }
    if let Some(note) = &message.video_note {
        return Some(Film {
            file_id: &note.file_id,
            bytes: note.file_size,
            duration: note.duration,
            thumbnail: note.thumbnail.as_ref(),
        });
    }

    let document = message.document.as_ref()?;
    let duration = match document.mime_type.as_deref()?.split_once('/')?.0 {
        "image" => 0,
        "video" => UNTOLD_DURATION,
        _ => return None,
    };
    Some(Film {
        file_id: &document.file_id,
        bytes: document.file_size,
        duration,
        thumbnail: document.thumbnail.as_ref(),
    })
}

/// The file with a picture of what is in `message`, if Telegram keeps one.
fn still(message: &Message) -> Option<&str> {
    if let Some(sizes) = &message.photo {
        return fitting(sizes).map(|size| size.file_id.as_str());
    }
    if let Some(sticker) = &message.sticker {
        // One that moves is no picture itself, but its preview is.
        return if sticker.is_animated || sticker.is_video {
            sticker.thumbnail.as_ref().map(|size| size.file_id.as_str())
        } else {
            Some(&sticker.file_id)
        };
    }
    film(message)?.thumbnail.map(|size| size.file_id.as_str())
}

/// The smallest of the `sizes` of a photo that is large enough, or else the
/// largest there is.
fn fitting(sizes: &[PhotoSize]) -> Option<&PhotoSize> {
    let side = |size: &&PhotoSize| size.width.max(size.height);
    (sizes.iter())
        .filter(|size| side(size) >= ENOUGH)
        .min_by_key(side)
        .or_else(|| sizes.iter().max_by_key(side))
}

/// The picture Telegram keeps under `file_id`.
async fn looked_at(app: &App, file_id: &str) -> Option<Picture> {
    let bytes = fetch(&app.bot, file_id, PICTURE_TIMEOUT).await?;
    Picture::new(bytes.to_vec())
}

/// The frames of `film`. Empty if there is nothing to cut them with, or the
/// film is too large or cannot be read.
async fn watched(app: &App, film: &Film<'_>) -> Vec<Picture> {
    let Some(ffmpeg) = app.downloader.as_ref().and_then(|tools| tools.ffmpeg()) else {
        debug!("no ffmpeg to look at the file with");
        return Vec::new();
    };
    if film.bytes.is_none_or(|bytes| bytes > MOST_BYTES) {
        debug!(bytes = film.bytes, "the file is too large to look at");
        return Vec::new();
    }
    let saved = match save(app, film.file_id).await {
        Ok(Some(saved)) => saved,
        Ok(None) => return Vec::new(),
        Err(error) => {
            debug!("cannot save the file to look at: {error}");
            return Vec::new();
        }
    };
    (frames(ffmpeg, saved.path(), film.duration).await)
        .into_iter()
        .filter_map(Picture::new)
        .collect()
}

/// The frames of `sticker`, if it is one that moves. Empty if it is not, or
/// cannot be read.
async fn in_motion(app: &App, sticker: &Sticker) -> Vec<Picture> {
    let frames = if sticker.is_animated {
        drawn(app, &sticker.file_id).await
    } else if sticker.is_video {
        let Some(ffmpeg) = app.downloader.as_ref().and_then(|tools| tools.ffmpeg()) else {
            debug!("no ffmpeg to look at the sticker with");
            return Vec::new();
        };
        match save(app, &sticker.file_id).await {
            Ok(Some(saved)) => of_sticker(ffmpeg, saved.path()).await,
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    frames.into_iter().filter_map(Picture::new).collect()
}

/// The frames of the animated sticker that Telegram keeps under `file_id`.
async fn drawn(app: &App, file_id: &str) -> Vec<Vec<u8>> {
    let Some(tgs) = fetch(&app.bot, file_id, PICTURE_TIMEOUT).await else {
        return Vec::new();
    };
    // The bot has one thread, and the rest of it goes on meanwhile.
    let drawing = tokio::task::spawn_blocking(move || drawings::frames(&tgs));
    match tokio::time::timeout(DRAWING_TIMEOUT, drawing).await {
        Ok(Ok(Ok(frames))) => return frames,
        Ok(Ok(Err(error))) => debug!("the sticker is not drawn: {error:#}"),
        Ok(Err(error)) => debug!("the drawing of a sticker failed: {error}"),
        Err(_) => debug!("the sticker takes too long to draw"),
    }
    Vec::new()
}

/// Fetches what Telegram keeps under `file_id` to the disk, where `ffmpeg` can
/// jump about in it. It leaves the memory before `ffmpeg` needs some.
pub async fn save(app: &App, file_id: &str) -> io::Result<Option<NamedTempFile>> {
    let Some(bytes) = fetch(&app.bot, file_id, FILE_TIMEOUT).await else {
        return Ok(None);
    };
    // Without an extension: `ffmpeg` is to go by what is in the file.
    let file = tempfile::Builder::new().prefix("seen-").tempfile()?;
    // Written piece by piece; `tokio::fs::write` would copy the whole first.
    let mut writer = tokio::fs::File::from_std(file.reopen()?);
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(Some(file))
}

/// Which of the pictures the Messages API takes starts with `bytes`.
fn media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        // Between the two is the length.
        Some("image/webp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use frankenstein::types::Message;
    use serde_json::json;
    use tempfile::TempDir;

    use super::{Picture, film, media_type, of};
    use crate::app::App;
    use crate::downloader::Downloader;
    use crate::drawings;
    use crate::testing::{NOTHING, Server, app, body, serve, serve_bytes};

    const FILE: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"file_id":"f","file_unique_id":"u","file_path":"seen/file"}}"#,
    );
    const REFUSED: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: file is too big"}"#,
    );
    /// A picture as far as its first bytes tell.
    const PICTURE: (u16, &str) = (200, "GIF89a and so on");
    const NOT_A_PICTURE: (u16, &str) = (200, "<html>");
    /// A whole picture of one pixel, which happens to be valid text.
    const PIXEL: (u16, &str) = (
        200,
        "GIF89a\x01\0\x01\0\u{80}\0RGBRGBRGBRGBRGBRGBRGBRGB,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;",
    );

    const THUMBNAIL: &str =
        r#""thumbnail":{"file_id":"preview","file_unique_id":"p","width":320,"height":180}"#;
    /// What a video says of itself, but for how large its file is.
    const VIDEO: &str =
        r#""file_id":"film","file_unique_id":"v","width":1280,"height":720,"duration":4"#;

    /// A message with `rest` as its fields besides the usual ones.
    fn message(rest: &str) -> Message {
        serde_json::from_str(&format!(
            r#"{{"message_id":3,"date":1700000000,
                "chat":{{"id":-100,"type":"supergroup","title":"Group"}},{rest}}}"#
        ))
        .unwrap()
    }

    /// A photo in the sizes given as width and height, each named after them.
    fn photo(sizes: &[(u32, u32)]) -> Message {
        let sizes: Vec<_> = (sizes.iter())
            .map(|(width, height)| {
                let name = format!("{width}x{height}");
                json!({"file_id": name, "file_unique_id": name, "width": width, "height": height})
            })
            .collect();
        message(&format!(r#""photo":{}"#, json!(sizes)))
    }

    /// The bot with an `ffmpeg` at `path`.
    async fn app_with_ffmpeg(telegram: &Server, path: &str) -> (App, TempDir) {
        let rates = serve(vec![]).await;
        let (mut app, dir) = app(telegram, &rates).await;
        let downloader = Downloader::without_tools(dir.path().to_owned());
        app.downloader = Some(Arc::new(downloader.with_ffmpeg(PathBuf::from(path))));
        (app, dir)
    }

    /// The files Telegram was asked for, in order.
    fn asked_for(telegram: &Server) -> Vec<String> {
        (telegram.requests().iter())
            .filter(|request| request.starts_with("POST /bot1:test/getFile "))
            .map(|request| body(request)["file_id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What is seen in `message` by a bot without `ffmpeg`, when Telegram
    /// has a picture for whatever it is asked for, and what that was.
    async fn seen_plainly(message: &Message) -> (Vec<Picture>, Vec<String>) {
        let telegram = serve(vec![FILE, PICTURE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;
        let seen = of(&app, message).await;
        (seen, asked_for(&telegram))
    }

    fn the_picture() -> Vec<Picture> {
        vec![Picture {
            media_type: "image/gif",
            bytes: PICTURE.1.into(),
        }]
    }

    #[test]
    fn a_picture_is_worded_as_the_messages_api_takes_it() {
        let picture = Picture {
            media_type: "image/png",
            bytes: vec![0xFB, 0xFF, 0xFE, 0x00],
        };
        assert_eq!(
            picture.block(),
            json!({"type": "image", "source":
                {"type": "base64", "media_type": "image/png", "data": "+//+AA=="}})
        );
    }

    #[test]
    fn the_kind_of_a_picture_is_told_by_its_first_bytes() {
        for (bytes, expected) in [
            (&b"\xFF\xD8\xFF\xE0\0\x10JFIF"[..], Some("image/jpeg")),
            (b"\x89PNG\r\n\x1A\n\0\0\0\rIHDR", Some("image/png")),
            (b"GIF87a\x01\0", Some("image/gif")),
            (b"GIF89a\x01\0", Some("image/gif")),
            (b"RIFF\x24\0\0\0WEBPVP8 ", Some("image/webp")),
            (b"RIFF\x24\0\0\0WAVEfmt ", None),
            (b"RIFF", None),
            (b"\0\0\0\x18ftypmp42", None),
            (b"<html>", None),
            (b"", None),
        ] {
            assert_eq!(media_type(bytes), expected, "{bytes:?}");
        }
    }

    #[tokio::test]
    async fn a_photo_is_seen_in_the_smallest_size_that_is_large_enough() {
        for (sizes, expected) in [
            (
                &[(90, 67), (320, 240), (800, 600), (1280, 960), (2560, 1920)][..],
                "1280x960",
            ),
            (
                &[(67, 90), (600, 800), (960, 1280), (1920, 2560)],
                "960x1280",
            ),
            (&[(90, 90), (1000, 200), (1280, 256)], "1000x200"),
            (&[(90, 67), (320, 240), (800, 600)], "800x600"),
        ] {
            let (seen, asked) = seen_plainly(&photo(sizes)).await;
            assert_eq!(asked, [expected]);
            assert_eq!(seen, the_picture());
        }
    }

    #[tokio::test]
    async fn without_ffmpeg_whatever_moves_is_seen_by_its_preview() {
        for rest in [
            format!(r#""video":{{{VIDEO},"file_size":9000,{THUMBNAIL}}}"#),
            // Telegram describes an animation as a document too.
            format!(
                r#""animation":{{{VIDEO},"file_size":9000,{THUMBNAIL}}},
                "document":{{"file_id":"film","file_unique_id":"v","mime_type":"video/mp4"}}"#
            ),
            format!(
                r#""video_note":{{"file_id":"film","file_unique_id":"v","length":384,
                "duration":4,"file_size":9000,{THUMBNAIL}}}"#
            ),
            format!(
                r#""document":{{"file_id":"film","file_unique_id":"v",
                "mime_type":"video/x-matroska","file_size":9000,{THUMBNAIL}}}"#
            ),
            format!(
                r#""document":{{"file_id":"scan","file_unique_id":"s",
                "mime_type":"image/png","file_size":9000,{THUMBNAIL}}}"#
            ),
        ] {
            let (seen, asked) = seen_plainly(&message(&rest)).await;
            assert_eq!(asked, ["preview"], "{rest}");
            assert_eq!(seen, the_picture(), "{rest}");
        }
    }

    #[test]
    fn a_picture_sent_as_a_document_does_not_last_and_a_video_does() {
        for (mime_type, expected) in [
            ("image/png", Some(0)),
            ("video/mp4", Some(20)),
            ("text/plain", None),
        ] {
            let document = message(&format!(
                r#""document":{{"file_id":"f","file_unique_id":"d","mime_type":"{mime_type}"}}"#
            ));
            let duration = film(&document).map(|film| film.duration);
            assert_eq!(duration, expected, "{mime_type}");
        }
    }

    /// A sticker of the kind given: a drawing that moves, a video, or neither.
    fn sticker(is_animated: bool, is_video: bool) -> Message {
        message(&format!(
            r#""sticker":{{"file_id":"sticker","file_unique_id":"s","type":"regular",
            "width":512,"height":512,"is_animated":{is_animated},"is_video":{is_video},
            "file_size":9000,{THUMBNAIL}}}"#
        ))
    }

    #[tokio::test]
    async fn a_still_sticker_is_seen_itself_and_a_video_one_without_ffmpeg_by_its_preview() {
        for (is_video, expected) in [(false, "sticker"), (true, "preview")] {
            let (seen, asked) = seen_plainly(&sticker(false, is_video)).await;
            assert_eq!(asked, [expected]);
            assert_eq!(seen, the_picture());
        }
    }

    #[tokio::test]
    async fn a_drawn_sticker_is_seen_in_motion() {
        let file = (200, FILE.1.into());
        let telegram = serve_bytes(vec![file, (200, drawings::tests::moving_square())]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        let seen = of(&app, &sticker(true, false)).await;

        assert_eq!(asked_for(&telegram), ["sticker"]);
        assert_eq!(seen.len(), 6);
        assert!(
            seen.iter()
                .all(|picture| picture.media_type == "image/webp")
        );
        assert!(seen.windows(2).all(|pair| pair[0] != pair[1]));
    }

    #[tokio::test]
    async fn a_moving_sticker_that_does_not_open_is_seen_by_its_preview() {
        for (is_animated, is_video) in [(true, false), (false, true)] {
            for replies in [
                vec![FILE, NOT_A_PICTURE, FILE, PICTURE],
                vec![REFUSED, FILE, PICTURE],
            ] {
                let telegram = serve(replies).await;
                let (app, _dir) = app_with_ffmpeg(&telegram, "no-ffmpeg-here").await;

                let seen = of(&app, &sticker(is_animated, is_video)).await;

                assert_eq!(seen, the_picture());
                assert_eq!(asked_for(&telegram), ["sticker", "preview"]);
            }
        }
    }

    #[tokio::test]
    async fn nothing_else_is_looked_at() {
        for rest in [
            r#""text":"привіт""#.to_owned(),
            format!(
                r#""document":{{"file_id":"paper","file_unique_id":"d",
                "mime_type":"application/pdf","file_size":9000,{THUMBNAIL}}}"#
            ),
            format!(
                r#""document":{{"file_id":"unnamed","file_unique_id":"d","file_name":"cat.png",
                "file_size":9000,{THUMBNAIL}}}"#
            ),
            format!(
                r#""audio":{{"file_id":"song","file_unique_id":"a","duration":200,{THUMBNAIL}}}"#
            ),
            format!(r#""video":{{{VIDEO},"file_size":9000}}"#),
            r#""photo":[]"#.to_owned(),
        ] {
            let (seen, asked) = seen_plainly(&message(&rest)).await;
            assert_eq!(asked, NOTHING, "{rest}");
            assert_eq!(seen, [], "{rest}");
        }
    }

    #[tokio::test]
    async fn what_is_no_picture_or_cannot_be_had_is_not_seen() {
        for replies in [
            vec![FILE, NOT_A_PICTURE],
            vec![FILE, (404, "GIF89a")],
            vec![REFUSED],
            vec![],
        ] {
            let telegram = serve(replies.clone()).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app(&telegram, &rates).await;
            assert_eq!(of(&app, &photo(&[(800, 600)])).await, [], "{replies:?}");
        }
    }

    #[tokio::test]
    async fn a_video_no_frame_comes_out_of_is_seen_by_its_preview() {
        // The largest file the Bot API gives out.
        let video = format!(r#""video":{{{VIDEO},"file_size":20971520,{THUMBNAIL}}}"#);
        for replies in [
            vec![FILE, NOT_A_PICTURE, FILE, PICTURE],
            vec![REFUSED, FILE, PICTURE],
        ] {
            let telegram = serve(replies).await;
            let (app, _dir) = app_with_ffmpeg(&telegram, "no-ffmpeg-here").await;

            assert_eq!(of(&app, &message(&video)).await, the_picture());
            assert_eq!(asked_for(&telegram), ["film", "preview"]);
        }
    }

    #[tokio::test]
    async fn a_video_too_large_or_of_unknown_size_is_not_even_asked_for() {
        for size in [r#""file_size":20971521,"#, ""] {
            let video = format!(r#""video":{{{VIDEO},{size}{THUMBNAIL}}}"#);
            let telegram = serve(vec![FILE, PICTURE]).await;
            let (app, _dir) = app_with_ffmpeg(&telegram, "no-ffmpeg-here").await;

            assert_eq!(of(&app, &message(&video)).await, the_picture());
            assert_eq!(asked_for(&telegram), ["preview"]);
        }
    }

    #[tokio::test]
    #[ignore = "needs ffmpeg"]
    async fn with_ffmpeg_the_file_itself_is_seen_as_jpeg_frames() {
        for rest in [
            format!(
                r#""document":{{"file_id":"film","file_unique_id":"d","mime_type":"image/gif",
                "file_size":9000,{THUMBNAIL}}}"#
            ),
            format!(
                r#""video_note":{{"file_id":"film","file_unique_id":"v","length":1,
                "duration":0,"file_size":9000,{THUMBNAIL}}}"#
            ),
        ] {
            let telegram = serve(vec![FILE, PIXEL]).await;
            let (app, _dir) = app_with_ffmpeg(&telegram, "ffmpeg").await;

            let seen = of(&app, &message(&rest)).await;

            assert_eq!(asked_for(&telegram), ["film"]);
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].media_type, "image/jpeg");
            assert!(seen[0].bytes.starts_with(b"\xFF\xD8\xFF"));
        }
    }
}
