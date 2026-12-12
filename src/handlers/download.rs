//! Posts the video or photos behind a `TikTok`, Instagram or Pinterest link:
//! automatically when a link shows up in a chat, or on `/dl <link>`.

use anyhow::Result;
use frankenstein::AsyncTelegramApi;
use frankenstein::input_media::{InputMediaPhoto, InputMediaVideo, MediaGroupInputMedia};
use frankenstein::methods::{
    SendAnimationParams, SendMediaGroupParams, SendPhotoParams, SendVideoParams,
};
use frankenstein::types::{ChatAction, Message};
use tracing::{info, warn};
use url::Url;

use crate::app::App;
use crate::downloader::{DownloadError, Downloader, FileKind, MediaFile};
use crate::media_links;
use crate::telegram::{Target, reply_text, reply_to, send_text, with_chat_action};
use crate::texts;

/// Telegram's limit for one album.
const ALBUM_SIZE: usize = 10;

/// `/dl <link>`: the explicit form, for chats where the bot cannot see plain messages.
pub async fn command(app: &App, message: &Message) -> Result<()> {
    let target = Target::of(message);
    if app.downloader.is_none() {
        return Ok(send_text(&app.bot, target, texts::DOWNLOADS_UNAVAILABLE).await?);
    }

    let links = media_links::find(text_of(message));
    if links.is_empty() {
        return Ok(send_text(&app.bot, target, texts::DOWNLOAD_USAGE).await?);
    }
    post_all(app, message, &links).await
}

/// Downloads every link and answers `message` with what it shows, one by one.
pub async fn post_all(app: &App, message: &Message, links: &[Url]) -> Result<()> {
    let Some(downloader) = &app.downloader else {
        return Ok(());
    };
    let target = Target::of(message);

    for link in links {
        let action = if media_links::is_photo(link) {
            ChatAction::UploadPhoto
        } else {
            ChatAction::UploadVideo
        };
        let work = post(app, downloader, message, link);
        with_chat_action(&app.bot, target, action, work).await?;
    }
    Ok(())
}

async fn post(app: &App, downloader: &Downloader, message: &Message, link: &Url) -> Result<()> {
    let download = match downloader.download(link).await {
        Ok(download) => download,
        Err(DownloadError::TooLarge) => {
            return Ok(reply_text(&app.bot, message, texts::FILE_TOO_LARGE).await?);
        }
        Err(DownloadError::RegionBlocked) => {
            info!(%link, "the post is blocked in the bot's region");
            return Ok(reply_text(&app.bot, message, texts::REGION_BLOCKED).await?);
        }
        Err(DownloadError::LoginRequired) => {
            info!(%link, "the post needs a login");
            return Ok(reply_text(&app.bot, message, texts::LOGIN_REQUIRED).await?);
        }
        Err(DownloadError::Refused) => {
            warn!(%link, "the site turned the bot away");
            return Ok(reply_text(&app.bot, message, texts::DOWNLOAD_FAILED).await?);
        }
        Err(DownloadError::Failed(error)) => {
            warn!(%link, "download failed: {error:#}");
            return Ok(reply_text(&app.bot, message, texts::DOWNLOAD_FAILED).await?);
        }
    };

    send(app, message, &download.files).await?;
    info!(chat = message.chat.id, %link, files = download.files.len(), "posted");
    Ok(())
}

/// Sends the files as replies to `message`: photos and videos in albums,
/// animations one by one, since an album cannot hold them.
async fn send(app: &App, message: &Message, files: &[MediaFile]) -> Result<()> {
    let (animations, album): (Vec<_>, Vec<_>) = files
        .iter()
        .partition(|file| file.kind == FileKind::Animation);

    for group in album.chunks(ALBUM_SIZE) {
        match group {
            [single] => send_one(app, message, single).await?,
            group => send_album(app, message, group).await?,
        }
    }
    for animation in animations {
        send_one(app, message, animation).await?;
    }
    Ok(())
}

async fn send_one(app: &App, message: &Message, file: &MediaFile) -> Result<()> {
    let target = Target::of(message);
    match file.kind {
        FileKind::Video => {
            let params = SendVideoParams::builder()
                .chat_id(target.chat_id)
                .maybe_message_thread_id(target.thread_id)
                .video(file.path.clone())
                .maybe_width(file.width)
                .maybe_height(file.height)
                .maybe_duration(file.duration)
                .supports_streaming(true)
                .reply_parameters(reply_to(message))
                .build();
            app.bot.send_video(&params).await?;
        }
        FileKind::Photo => {
            let params = SendPhotoParams::builder()
                .chat_id(target.chat_id)
                .maybe_message_thread_id(target.thread_id)
                .photo(file.path.clone())
                .reply_parameters(reply_to(message))
                .build();
            app.bot.send_photo(&params).await?;
        }
        FileKind::Animation => {
            let params = SendAnimationParams::builder()
                .chat_id(target.chat_id)
                .maybe_message_thread_id(target.thread_id)
                .animation(file.path.clone())
                .reply_parameters(reply_to(message))
                .build();
            app.bot.send_animation(&params).await?;
        }
    }
    Ok(())
}

async fn send_album(app: &App, message: &Message, files: &[&MediaFile]) -> Result<()> {
    let target = Target::of(message);
    let media = files
        .iter()
        .map(|file| match file.kind {
            FileKind::Video => MediaGroupInputMedia::Video(
                InputMediaVideo::builder()
                    .media(file.path.clone())
                    .maybe_width(file.width)
                    .maybe_height(file.height)
                    .maybe_duration(file.duration)
                    .supports_streaming(true)
                    .build(),
            ),
            FileKind::Photo | FileKind::Animation => MediaGroupInputMedia::Photo(
                InputMediaPhoto::builder().media(file.path.clone()).build(),
            ),
        })
        .collect();

    let params = SendMediaGroupParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .media(media)
        .reply_parameters(reply_to(message))
        .build();
    app.bot.send_media_group(&params).await?;
    Ok(())
}

/// The text a message carries, whether it is a plain message or a caption.
pub fn text_of(message: &Message) -> &str {
    message
        .text
        .as_deref()
        .or(message.caption.as_deref())
        .unwrap_or_default()
}
