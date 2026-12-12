//! What a message read over the bot's other connection holds, for a quote
//! sticker: the same as `handlers::quote` makes of a message the Bot API
//! describes, from what Telegram's own protocol says of it.

use std::sync::Arc;
use std::time::Duration;

use grammers_client::media::{Document, Downloadable, Media, Photo, PhotoSize};
use grammers_client::message::Message;
use grammers_client::{Client, tl};

use crate::quote::{self, Content, Icon, Image};
use crate::texts;

/// A picture that takes longer is not worth making the chat wait for.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10);
/// A preview or a sticker is far smaller than this; anything larger is not one.
const LARGEST_DOWNLOAD: usize = 4 * 1024 * 1024;

/// Where the picture of a message is kept.
pub enum Preview {
    /// One of the sizes of a photo, or of the previews of a file.
    Size(PhotoSize),
    /// The file itself, which is a picture: a sticker that does not move.
    Whole(Document),
}

impl Preview {
    /// The picture, fetched. `None` if it cannot be had in time.
    pub async fn download(&self, client: &Client) -> Option<Arc<[u8]>> {
        let fetched = async {
            match self {
                Self::Size(size) => fetch(client, size).await,
                Self::Whole(document) => fetch(client, document).await,
            }
        };
        tokio::time::timeout(DOWNLOAD_TIMEOUT, fetched)
            .await
            .ok()
            .flatten()
    }
}

async fn fetch<D: Downloadable>(client: &Client, kept: &D) -> Option<Arc<[u8]>> {
    let mut bytes = Vec::new();
    let mut download = client.iter_download(kept);
    while let Some(chunk) = download.next().await.ok()? {
        bytes.extend(chunk);
        if bytes.len() > LARGEST_DOWNLOAD {
            return None;
        }
    }
    Some(Arc::from(bytes))
}

/// What `message` holds, with its picture still to be fetched, and where
/// that picture is kept.
pub fn held(message: &Message) -> (Content, Option<Preview>) {
    let caption = message.text().trim();
    let words = |label: &str| {
        let words = if caption.is_empty() { label } else { caption };
        Content::Text(words.to_owned())
    };
    let card = |icon: Icon, title: &str, detail: String| Content::Card {
        icon,
        title: title.to_owned(),
        detail,
        caption: String::new(),
    };

    let content = match message.media() {
        Some(Media::Photo(photo)) => return of_photo(&photo, caption),
        Some(Media::Document(document)) => return of_document(&document, caption),
        Some(Media::Sticker(sticker)) => {
            let label = match sticker.emoji() {
                "" => texts::QUOTED_STICKER.to_owned(),
                emoji => format!("{emoji} {}", texts::QUOTED_STICKER),
            };
            // One that moves is a film or a drawing program; its preview is a picture.
            let document = sticker.document;
            let preview = if document.mime_type() == Some("image/webp") {
                Some(Preview::Whole(document))
            } else {
                fitting(document.thumbs())
            };
            return match preview {
                Some(preview) => {
                    let image = unfetched(&label);
                    (Content::Sticker { image }, Some(preview))
                }
                None => (Content::Text(label), None),
            };
        }
        Some(Media::Poll(poll)) => {
            let tl::enums::TextWithEntities::Entities(question) = poll.question();
            let options = poll
                .iter_answers()
                .map(|answer| {
                    let tl::enums::TextWithEntities::Entities(option) = answer.text();
                    option.text
                })
                .collect();
            Content::Poll {
                question: question.text.clone(),
                options,
            }
        }
        Some(Media::Venue(venue)) => card(Icon::Place, venue.title(), venue.address().to_owned()),
        Some(Media::Geo(_) | Media::GeoLive(_)) => {
            card(Icon::Place, texts::QUOTED_LOCATION, String::new())
        }
        Some(Media::Contact(contact)) => {
            let name = format!("{} {}", contact.first_name(), contact.last_name());
            card(
                Icon::Contact,
                name.trim(),
                contact.phone_number().to_owned(),
            )
        }
        Some(Media::Dice(dice)) => Content::Text(format!("{} {}", dice.emoji(), dice.value())),
        _ if caption.is_empty() => card(Icon::Other, texts::QUOTED_OTHER_KIND, String::new()),
        _ => words(""),
    };
    (content, None)
}

fn of_photo(photo: &Photo, caption: &str) -> (Content, Option<Preview>) {
    let preview = fitting(photo.thumbs()).filter(|_| !photo.is_spoiler());
    picture(texts::QUOTED_PHOTO, preview, false, None, caption)
}

/// What a file holds: Telegram keeps a video, a GIF, a video message, a
/// voice message and a song as files, and says which it is beside them.
fn of_document(document: &Document, caption: &str) -> (Content, Option<Preview>) {
    use tl::enums::DocumentAttribute as Attribute;

    // A file Telegram no longer keeps has nothing to say about itself.
    let Some(tl::enums::Document::Document(raw)) = &document.raw.document else {
        let gone = Content::Card {
            icon: Icon::File,
            title: texts::QUOTED_DOCUMENT.to_owned(),
            detail: String::new(),
            caption: caption.to_owned(),
        };
        return (gone, None);
    };
    let attributes = raw.attributes.as_slice();
    let video = attributes.iter().find_map(|attribute| match attribute {
        Attribute::Video(video) => Some(video),
        _ => None,
    });
    let audio = attributes.iter().find_map(|attribute| match attribute {
        Attribute::Audio(audio) => Some(audio),
        _ => None,
    });
    let preview = || fitting(document.thumbs()).filter(|_| !document.is_spoiler());
    let length = quote::clock(seconds(document.duration().unwrap_or_default()));

    if video.is_some_and(|video| video.round_message) {
        let Some(preview) = preview() else {
            return (Content::Text(texts::QUOTED_VIDEO_NOTE.to_owned()), None);
        };
        let round = Content::Round {
            image: unfetched(texts::QUOTED_VIDEO_NOTE),
            badge: Some(length),
        };
        return (round, Some(preview));
    }
    if document.is_animated() {
        let badge = Some(texts::QUOTED_GIF.to_owned());
        return picture(texts::QUOTED_ANIMATION, preview(), false, badge, caption);
    }
    if video.is_some() {
        return picture(texts::QUOTED_VIDEO, preview(), true, Some(length), caption);
    }

    let content = match audio {
        Some(audio) if audio.voice => Content::Voice {
            waveform: audio.waveform.as_deref().map_or_else(Vec::new, unpacked),
            duration: length,
            caption: caption.to_owned(),
        },
        Some(audio) => {
            let title = audio.title.as_deref().or(document.name());
            let detail = match &audio.performer {
                Some(performer) => format!("{performer} · {length}"),
                None => length,
            };
            Content::Card {
                icon: Icon::Audio,
                title: title.unwrap_or(texts::QUOTED_AUDIO).to_owned(),
                detail,
                caption: caption.to_owned(),
            }
        }
        None => {
            let name = document.name().filter(|name| !name.is_empty());
            let size = document.size().and_then(|size| u64::try_from(size).ok());
            Content::Card {
                icon: Icon::File,
                title: name.unwrap_or(texts::QUOTED_DOCUMENT).to_owned(),
                detail: size.map_or_else(String::new, quote::size),
                caption: caption.to_owned(),
            }
        }
    };
    (content, None)
}

/// A photo, or the preview of a video or a GIF; without a `preview` to draw
/// it from, the words that stand in for it.
fn picture(
    label: &str,
    preview: Option<Preview>,
    plays: bool,
    badge: Option<String>,
    caption: &str,
) -> (Content, Option<Preview>) {
    let Some(preview) = preview else {
        let words = if caption.is_empty() { label } else { caption };
        return (Content::Text(words.to_owned()), None);
    };
    let picture = Content::Picture {
        image: unfetched(label),
        plays,
        badge,
        caption: caption.to_owned(),
    };
    (picture, Some(preview))
}

/// A picture not fetched yet, which `label` stands in for.
fn unfetched(label: &str) -> Image {
    Image {
        bytes: Arc::from(&[][..]),
        label: label.to_owned(),
    }
}

/// Which of the `sizes` Telegram keeps a picture in to draw it from. Only
/// those that are downloaded count: the ones that come inside the message
/// are a blur or an outline.
fn fitting(sizes: Vec<PhotoSize>) -> Option<Preview> {
    let mut kept: Vec<(u32, PhotoSize)> = sizes
        .into_iter()
        .filter_map(|size| {
            let width = match &size {
                PhotoSize::Size(size) => size.width,
                PhotoSize::Progressive(size) => size.width,
                _ => return None,
            };
            Some((u32::try_from(width).ok()?, size))
        })
        .collect();
    let widths: Vec<u32> = kept.iter().map(|(width, _)| *width).collect();
    let index = quote::fitting(&widths)?;
    Some(Preview::Size(kept.swap_remove(index).1))
}

/// A length of time in whole seconds.
fn seconds(length: f64) -> u32 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the length is clamped to what fits first"
    )]
    let seconds = length.clamp(0.0, f64::from(u32::MAX)) as u32;
    seconds
}

/// The bars of a voice message as Telegram packs them: five bits a bar, one
/// after another from the lowest bit of the first byte.
fn unpacked(waveform: &[u8]) -> Vec<u8> {
    let bit = |at: usize| waveform[at / 8] >> (at % 8) & 1;
    (0..waveform.len() * 8 / 5)
        .map(|bar| (0..5).fold(0, |value, place| value | bit(bar * 5 + place) << place))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{seconds, unpacked};

    #[test]
    fn a_waveform_is_unpacked_from_five_bits_a_bar() {
        assert_eq!(unpacked(&[0b0001_1111, 0b0111_1100]), [31, 0, 31]);
        assert_eq!(unpacked(&[0b1010_0001, 0b0000_0001]), [1, 13, 0]);
        assert_eq!(unpacked(&[0xFF]), [31]);
        assert_eq!(unpacked(&[]), [] as [u8; 0]);
    }

    #[test]
    fn a_length_is_counted_in_whole_seconds() {
        assert_eq!(seconds(7.9), 7);
        assert_eq!(seconds(-1.0), 0);
        assert_eq!(seconds(f64::NAN), 0);
    }
}
