//! `/music <name>`: finds songs by name and sends the one that is picked as
//! audio, for Telegram's music player.
//!
//! The command answers with a list of songs, a button each. A press turns the
//! list into a note that the song is being fetched, and then into the song
//! itself: the audio comes as an answer to the command and the list goes away.
//! The buttons carry the ids of the songs, so a list keeps working across
//! restarts of the bot.

use anyhow::Result;
use frankenstein::AsyncTelegramApi;
use frankenstein::input_file::FileUpload;
use frankenstein::methods::{
    DeleteMessageParams, EditMessageTextParams, SendAudioParams, SendMessageParams,
};
use frankenstein::types::{
    CallbackQuery, ChatAction, InlineKeyboardButton, InlineKeyboardMarkup,
    MaybeInaccessibleMessage, Message, ReplyMarkup,
};
use tracing::{info, warn};

use crate::app::App;
use crate::downloader::{DownloadError, Source, Track};
use crate::handlers::access;
use crate::handlers::convert::REMOVE;
use crate::music::{self, Song};
use crate::telegram::{Target, reply_text, reply_to, send_text, with_chat_action};
use crate::texts;

/// What the data of a song's button starts with; the id of the song follows.
const PICK: &str = "song:";
/// What stands before the length of a song on its button.
const LENGTH: &str = " · ";
/// The longest name shown on a button; Telegram cuts longer ones mid-word.
const MAX_NAME_CHARS: usize = 48;

/// `/music <name>`: answers with the songs that match, to pick one from.
pub async fn command(app: &App, message: &Message) -> Result<()> {
    if app.downloader.is_none() {
        let target = Target::of(message);
        return Ok(send_text(&app.bot, target, texts::DOWNLOADS_UNAVAILABLE).await?);
    }

    let text = message.text.as_deref().unwrap_or_default();
    // What follows the command itself.
    let asked = text
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest);
    let query = music::tidy_query(asked);
    if query.is_empty() {
        return Ok(reply_text(&app.bot, message, texts::MUSIC_USAGE).await?);
    }

    let target = Target::of(message);
    let search = find(app, &query);
    let songs = match with_chat_action(&app.bot, target, ChatAction::Typing, search).await {
        Ok(songs) => songs,
        Err(error) => {
            warn!(query, "the search for songs failed: {error:#}");
            return Ok(reply_text(&app.bot, message, texts::MUSIC_SEARCH_FAILED).await?);
        }
    };
    if songs.is_empty() {
        let none = texts::MUSIC_NOT_FOUND.replace("{query}", &query);
        return Ok(reply_text(&app.bot, message, &none).await?);
    }

    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(texts::MUSIC_PICK.replace("{query}", &query))
        // The audio will answer the command, so the list must lead back to it.
        .reply_parameters(reply_to(message))
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(keyboard(&songs)))
        .build();
    app.bot.send_message(&params).await?;
    info!(
        chat = target.chat_id,
        query,
        songs = songs.len(),
        "songs offered"
    );
    Ok(())
}

/// Searches the catalog, and with `yt-dlp` when the catalog lets the bot down.
async fn find(app: &App, query: &str) -> Result<Vec<Song>> {
    let problem = match app.catalog.search(query).await {
        Ok(songs) => return Ok(songs),
        Err(problem) => problem,
    };
    warn!("the catalog did not answer, asking yt-dlp instead: {problem:#}");
    match &app.downloader {
        Some(downloader) => downloader.find_songs(query).await,
        None => Err(problem),
    }
}

/// A button per song, and one that takes the list away.
fn keyboard(songs: &[Song]) -> InlineKeyboardMarkup {
    let mut rows: Vec<Vec<InlineKeyboardButton>> = songs
        .iter()
        .map(|song| {
            let button = InlineKeyboardButton::builder()
                .text(label(song))
                .callback_data(format!("{PICK}{}", song.id))
                .build();
            vec![button]
        })
        .collect();
    let close = InlineKeyboardButton::builder()
        .text(texts::MUSIC_CLOSE_BUTTON)
        .callback_data(REMOVE)
        .build();
    rows.push(vec![close]);
    InlineKeyboardMarkup::builder()
        .inline_keyboard(rows)
        .build()
}

/// What the button of a song says: "Artist – Title · 3:49".
fn label(song: &Song) -> String {
    let name = song.name();
    let mut label: String = name.chars().take(MAX_NAME_CHARS).collect();
    if label.len() < name.len() {
        label = format!("{}…", label.trim_end());
    }
    if let Some(duration) = song.duration {
        label = format!("{label}{LENGTH}{}", music::clock(duration));
    }
    label
}

/// The song `id` as its button tells it: the reverse of [`label`], except that
/// a long name stays cut.
fn on_button(id: &str, label: &str) -> Song {
    let length = label
        .rsplit_once(LENGTH)
        .and_then(|(name, length)| Some((name, music::seconds(length)?)));
    match length {
        Some((name, duration)) => Song::named(id, name, Some(duration)),
        None => Song::named(id, label, None),
    }
}

/// The id of the song whose button carries `data`; `None` for other buttons
/// and for data that was tampered with.
pub fn picked(data: &str) -> Option<&str> {
    data.strip_prefix(PICK).filter(|id| music::is_song_id(id))
}

/// A song was picked from a list: sends it and takes the list away.
pub async fn pick(app: &App, query: &CallbackQuery, id: &str) -> Result<()> {
    let Some(MaybeInaccessibleMessage::Message(list)) = &query.message else {
        // Telegram no longer shows the bot this message, so it cannot be redrawn.
        return access::acknowledge(app, query, Some(texts::MUSIC_LIST_EXPIRED)).await;
    };
    if !access::serves(app, list.chat.id, query.from.id).await? {
        return access::acknowledge(app, query, None).await;
    }
    let Some(_claim) = app.claim_song_list(list.chat.id, list.message_id) else {
        return access::acknowledge(app, query, Some(texts::MUSIC_ALREADY_LOADING)).await;
    };

    // Answered before the work starts, or the button spins until Telegram gives up.
    access::acknowledge(app, query, None).await?;
    let song = name_on_button(list, id);
    redraw(app, list, &texts::MUSIC_LOADING.replace("{song}", &song)).await;

    match deliver(app, list, &on_button(id, &song)).await {
        Ok(()) => {
            info!(chat = list.chat.id, id, song, "song sent");
            let params = DeleteMessageParams::builder()
                .chat_id(list.chat.id)
                .message_id(list.message_id)
                .build();
            if let Err(error) = app.bot.delete_message(&params).await {
                info!(
                    chat = list.chat.id,
                    "could not remove a list of songs: {error}"
                );
            }
        }
        Err(problem) => redraw(app, list, &problem.replace("{song}", &song)).await,
    }
    Ok(())
}

/// Sends `song` in answer to the command the list answered. On a failure
/// returns what to tell the chat, with `{song}` for the song's name.
async fn deliver(app: &App, list: &Message, song: &Song) -> Result<(), &'static str> {
    let id = song.id.as_str();
    // A song the bot sent before is still with Telegram: no need to fetch it again.
    match app.store.song_file(id).await {
        Ok(Some(file_id)) => match send(app, list, file_id.into(), None).await {
            Ok(_) => return Ok(()),
            Err(error) => {
                warn!(
                    id,
                    "Telegram did not take a known file, fetching anew: {error:#}"
                );
                if let Err(error) = app.store.forget_song_file(id).await {
                    warn!(id, "cannot forget the file of a song: {error:#}");
                }
            }
        },
        Ok(None) => {}
        Err(error) => warn!(id, "cannot look up the file of a song: {error:#}"),
    }

    let Some(downloader) = &app.downloader else {
        return Err(texts::MUSIC_FAILED);
    };
    let target = Target::of(list);
    let fetching = downloader.song(song);
    let track = with_chat_action(&app.bot, target, ChatAction::UploadDocument, fetching)
        .await
        .map_err(|error| match error {
            DownloadError::TooLarge => texts::MUSIC_TOO_LARGE,
            DownloadError::Refused => texts::MUSIC_REFUSED,
            DownloadError::RegionBlocked | DownloadError::LoginRequired => {
                info!(id, "the song is not shown to the bot: {error}");
                texts::MUSIC_LOCKED
            }
            DownloadError::Failed(error) => {
                warn!(id, "fetching a song failed: {error:#}");
                texts::MUSIC_FAILED
            }
        })?;

    let sending = send(app, list, track.path.clone().into(), Some(&track));
    let file_id = with_chat_action(&app.bot, target, ChatAction::UploadDocument, sending)
        .await
        .map_err(|error| {
            warn!(id, "sending a song failed: {error:#}");
            texts::MUSIC_FAILED
        })?;
    // A stand-in is not remembered: next time YouTube may give the song itself.
    if track.source == Source::YouTube
        && let Some(file_id) = file_id
        && let Err(error) = app.store.set_song_file(id, &file_id).await
    {
        warn!(id, "cannot remember the file of a song: {error:#}");
    }
    Ok(())
}

/// Sends `audio` in answer to the command that `list` answered, and returns
/// Telegram's id of the file. A fresh `track` brings its names and its cover;
/// a file Telegram already has kept them.
async fn send(
    app: &App,
    list: &Message,
    audio: FileUpload,
    track: Option<&Track>,
) -> Result<Option<String>> {
    let target = Target::of(list);
    let artist = track
        .map(|track| track.artist.clone())
        .filter(|artist| !artist.is_empty());
    let params = SendAudioParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .audio(audio)
        .maybe_caption(
            track
                .filter(|track| track.source == Source::SoundCloud)
                .map(|_| texts::MUSIC_FROM_SOUNDCLOUD.to_owned()),
        )
        .maybe_title(track.map(|track| track.title.clone()))
        .maybe_performer(artist)
        .maybe_duration(track.and_then(|track| track.duration))
        .maybe_thumbnail(
            track
                .and_then(|track| track.cover.clone())
                .map(FileUpload::from),
        )
        .maybe_reply_parameters(list.reply_to_message.as_deref().map(reply_to))
        .build();
    let sent = app.bot.send_audio(&params).await?.result;
    Ok(sent.audio.map(|audio| audio.file_id))
}

/// What the button of the song `id` under `list` says: the name of the song.
fn name_on_button(list: &Message, id: &str) -> String {
    let data = format!("{PICK}{id}");
    let buttons = list
        .reply_markup
        .iter()
        .flat_map(|keyboard| keyboard.inline_keyboard.iter().flatten());
    buttons
        .into_iter()
        .find(|button| button.callback_data.as_deref() == Some(data.as_str()))
        .map_or_else(|| "…".to_owned(), |button| button.text.clone())
}

/// Replaces the list with `text`; its buttons go away with it.
async fn redraw(app: &App, list: &Message, text: &str) {
    let params = EditMessageTextParams::builder()
        .chat_id(list.chat.id)
        .message_id(list.message_id)
        .text(text)
        .build();
    if let Err(error) = app.bot.edit_message_text(&params).await {
        info!(
            chat = list.chat.id,
            "could not redraw a list of songs: {error}"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use frankenstein::types::CallbackQuery;
    use serde_json::Value;

    use super::{label, on_button, picked};
    use crate::app::App;
    use crate::downloader::Downloader;
    use crate::music::{Catalog, Song};
    use crate::store::Status;
    use crate::testing::{
        DONE, NOTHING, SENT, Server, app, app_with_admin, body, group_message, method, serve,
    };
    use crate::texts;

    /// What the catalog answered to "lady gaga the dead dance".
    const SONGS: (u16, &str) = (200, include_str!("../fixtures/music_search.json"));
    const NO_SONGS: (u16, &str) = (200, r#"{"contents":{}}"#);
    const BROKEN: (u16, &str) = (500, r#"{"error":{"code":500}}"#);
    /// Telegram's answer to an audio sent: the message, with the id of its file.
    const AUDIO_SENT: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"message_id":10,"date":0,
            "chat":{"id":-100,"type":"supergroup","title":"Group"},
            "audio":{"file_id":"file-1","file_unique_id":"u1","duration":229}}}"#,
    );
    const REFUSED: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: wrong file identifier"}"#,
    );
    const DEAD_DANCE: &str = "uiK5NT9yQBQ";

    /// The bot of `app`, searching in `catalog` and with a downloader whose
    /// tools are missing: whatever it is asked to fetch fails.
    fn with_music(mut app: App, catalog: &Server, dir: &tempfile::TempDir) -> App {
        app.catalog = Catalog::new(app.bot.http(), format!("{}/search", catalog.url));
        app.downloader = Some(Arc::new(Downloader::without_tools(dir.path().to_owned())));
        app
    }

    /// A press by user 6 of the button with `data` under the list of songs
    /// (message 9) that answered the command (message 7) in the group -100.
    fn press(data: &str) -> CallbackQuery {
        serde_json::from_str(&format!(
            r#"{{"id":"press-1","from":{{"id":6,"is_bot":false,"first_name":"Bob"}},
                "chat_instance":"1","data":"{data}","message":{{"message_id":9,
                "date":1700000000,"chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                "reply_to_message":{{"message_id":7,"date":1700000000,
                    "chat":{{"id":-100,"type":"supergroup","title":"Group"}}}},
                "reply_markup":{{"inline_keyboard":[
                    [{{"text":"Lady Gaga – The Dead Dance · 3:49",
                       "callback_data":"song:{DEAD_DANCE}"}}],
                    [{{"text":"✖ Закрити","callback_data":"remove"}}]]}}}}}}"#
        ))
        .unwrap()
    }

    fn methods(telegram: &Server) -> Vec<String> {
        let requests = telegram.requests();
        requests
            .iter()
            .map(|request| method(request).to_owned())
            .collect()
    }

    #[test]
    fn a_button_says_who_sings_what_and_for_how_long() {
        let mut song = Song {
            id: DEAD_DANCE.to_owned(),
            title: "The Dead Dance".to_owned(),
            artist: "Lady Gaga".to_owned(),
            duration: Some(229),
        };
        assert_eq!(label(&song), "Lady Gaga – The Dead Dance · 3:49");

        song.duration = None;
        song.artist = String::new();
        assert_eq!(label(&song), "The Dead Dance");

        song.title = "Дуже ".repeat(20);
        song.duration = Some(61);
        let long = label(&song);
        assert!(long.ends_with("… · 1:01"), "{long}");
        assert!(long.chars().count() <= 48 + "… · 1:01".chars().count());
    }

    #[test]
    fn a_song_is_read_back_from_its_button() {
        let mut song = Song {
            id: DEAD_DANCE.to_owned(),
            title: "The Dead Dance".to_owned(),
            artist: "Lady Gaga".to_owned(),
            duration: Some(229),
        };
        assert_eq!(on_button(DEAD_DANCE, &label(&song)), song);

        song.title = "Judas · 1:2:3:4 – Live".to_owned();
        song.duration = None;
        assert_eq!(on_button(DEAD_DANCE, &label(&song)), song);

        song.artist = String::new();
        song.title = "Intro".to_owned();
        song.duration = Some(3723);
        assert_eq!(on_button(DEAD_DANCE, &label(&song)), song);

        song.title = "Дуже ".repeat(20);
        let cut = on_button(DEAD_DANCE, &label(&song));
        assert!(cut.title.ends_with("Дуже Дуж…"), "{}", cut.title);
        assert_eq!(cut.duration, Some(3723));
    }

    #[test]
    fn only_a_wellformed_song_button_is_a_pick() {
        assert_eq!(picked("song:uiK5NT9yQBQ"), Some(DEAD_DANCE));
        assert_eq!(picked("song:uiK5NT9yQBQ&list=1"), None);
        assert_eq!(picked("song:"), None);
        assert_eq!(picked("remove"), None);
        assert_eq!(picked("uiK5NT9yQBQ"), None);
    }

    #[tokio::test]
    async fn the_command_answers_with_a_button_per_song() {
        let telegram = serve(vec![SENT]).await;
        let catalog = serve(vec![SONGS]).await;
        let (app, dir) = app(&telegram, &serve(vec![]).await).await;
        let app = with_music(app, &catalog, &dir);

        app.handle(group_message("/music  lady gaga   the dead dance"))
            .await;

        let searches = catalog.requests();
        assert_eq!(searches.len(), 1);
        let search = body(&searches[0]);
        assert_eq!(search["query"], "lady gaga the dead dance");
        assert_eq!(search["context"]["client"]["clientName"], "WEB_REMIX");

        assert_eq!(methods(&telegram), ["sendMessage"]);
        let sent = body(&telegram.requests()[0]);
        assert_eq!(sent["chat_id"], -100);
        assert_eq!(sent["reply_parameters"]["message_id"], 7);
        assert_eq!(
            sent["text"],
            "🎵 «lady gaga the dead dance» — оберіть пісню:"
        );
        let rows = sent["reply_markup"]["inline_keyboard"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0][0]["text"], "Lady Gaga – The Dead Dance · 3:49");
        assert_eq!(rows[0][0]["callback_data"], "song:uiK5NT9yQBQ");
        assert_eq!(rows[4][0]["text"], texts::MUSIC_CLOSE_BUTTON);
        assert_eq!(rows[4][0]["callback_data"], "remove");
    }

    #[tokio::test]
    async fn the_command_alone_explains_itself_without_searching() {
        let telegram = serve(vec![SENT]).await;
        let catalog = serve(vec![]).await;
        let (app, dir) = app(&telegram, &serve(vec![]).await).await;
        let app = with_music(app, &catalog, &dir);

        app.handle(group_message("/music")).await;

        assert_eq!(catalog.requests(), NOTHING);
        assert_eq!(body(&telegram.requests()[0])["text"], texts::MUSIC_USAGE);
    }

    #[tokio::test]
    async fn a_search_that_finds_nothing_says_so() {
        let telegram = serve(vec![SENT]).await;
        let catalog = serve(vec![NO_SONGS]).await;
        let (app, dir) = app(&telegram, &serve(vec![]).await).await;
        let app = with_music(app, &catalog, &dir);

        app.handle(group_message("/music щось")).await;

        let sent = body(&telegram.requests()[0]);
        assert_eq!(sent["text"], "За запитом «щось» нічого не знайшлося 😔");
        assert_eq!(sent["reply_markup"], Value::Null);
    }

    #[tokio::test]
    async fn a_search_that_fails_everywhere_says_so() {
        let telegram = serve(vec![SENT]).await;
        let catalog = serve(vec![BROKEN]).await;
        let (app, dir) = app(&telegram, &serve(vec![]).await).await;
        let app = with_music(app, &catalog, &dir);

        app.handle(group_message("/music щось")).await;

        let sent = body(&telegram.requests()[0]);
        assert_eq!(sent["text"], texts::MUSIC_SEARCH_FAILED);
    }

    #[tokio::test]
    async fn without_the_download_tools_the_command_says_it_is_unavailable() {
        let telegram = serve(vec![SENT]).await;
        let (app, _dir) = app(&telegram, &serve(vec![]).await).await;

        app.handle(group_message("/music щось")).await;

        let sent = body(&telegram.requests()[0]);
        assert_eq!(sent["text"], texts::DOWNLOADS_UNAVAILABLE);
    }

    #[tokio::test]
    async fn a_song_sent_before_is_sent_again_by_its_file_and_the_list_goes_away() {
        let telegram = serve(vec![DONE, DONE, AUDIO_SENT, DONE]).await;
        let (app, _dir) = app(&telegram, &serve(vec![]).await).await;
        app.store.set_song_file(DEAD_DANCE, "file-1").await.unwrap();

        app.handle_callback(press("song:uiK5NT9yQBQ")).await;

        assert_eq!(
            methods(&telegram),
            [
                "answerCallbackQuery",
                "editMessageText",
                "sendAudio",
                "deleteMessage"
            ]
        );
        let requests = telegram.requests();
        assert_eq!(body(&requests[0])["callback_query_id"], "press-1");
        let note = body(&requests[1]);
        assert_eq!(note["message_id"], 9);
        assert_eq!(
            note["text"],
            "⏳ Завантажую: Lady Gaga – The Dead Dance · 3:49"
        );
        assert_eq!(note["reply_markup"], Value::Null);
        let audio = body(&requests[2]);
        assert_eq!(audio["chat_id"], -100);
        assert_eq!(audio["audio"], "file-1");
        assert_eq!(audio["reply_parameters"]["message_id"], 7);
        assert_eq!(body(&requests[3])["message_id"], 9);
    }

    #[tokio::test]
    async fn a_file_telegram_no_longer_takes_is_forgotten_and_fetched_anew() {
        // The fetch fails here, the tools being missing; what matters is that it is tried.
        let telegram = serve(vec![DONE, DONE, REFUSED, DONE]).await;
        let catalog = serve(vec![]).await;
        let (app, dir) = app(&telegram, &serve(vec![]).await).await;
        let app = with_music(app, &catalog, &dir);
        app.store.set_song_file(DEAD_DANCE, "stale").await.unwrap();

        app.handle_callback(press("song:uiK5NT9yQBQ")).await;

        assert_eq!(app.store.song_file(DEAD_DANCE).await.unwrap(), None);
        let requests = telegram.requests();
        let last = requests.last().unwrap();
        assert_eq!(method(last), "editMessageText");
        assert_eq!(
            body(last)["text"],
            "Не вдалося завантажити: Lady Gaga – The Dead Dance · 3:49 😔"
        );
    }

    #[tokio::test]
    async fn a_song_that_cannot_be_fetched_leaves_a_note_in_place_of_the_list() {
        let telegram = serve(vec![DONE, DONE, DONE]).await;
        let catalog = serve(vec![]).await;
        let (app, dir) = app(&telegram, &serve(vec![]).await).await;
        let app = with_music(app, &catalog, &dir);

        app.handle_callback(press("song:uiK5NT9yQBQ")).await;

        assert_eq!(
            methods(&telegram),
            ["answerCallbackQuery", "editMessageText", "editMessageText"]
        );
        let note = body(&telegram.requests()[2]);
        assert_eq!(
            note["text"],
            "Не вдалося завантажити: Lady Gaga – The Dead Dance · 3:49 😔"
        );
        // The list is free again: another press would be served.
        assert!(app.claim_song_list(-100, 9).is_some());
    }

    /// Has the bot fetch a song on a server that `YouTube` turns away, and
    /// returns what it sent instead of the list, and what it remembers.
    #[cfg(unix)]
    async fn picked_when_turned_away(name: &str, answers: Vec<(u16, &'static str)>) -> Picked {
        let telegram = serve(answers).await;
        let (mut app, dir) = app(&telegram, &serve(vec![]).await).await;
        app.downloader = Some(Arc::new(Downloader::turned_away(dir.path().to_owned())));
        let mut press = serde_json::to_value(press("song:uiK5NT9yQBQ")).unwrap();
        press["message"]["reply_markup"]["inline_keyboard"][0][0]["text"] = name.into();

        app.handle_callback(serde_json::from_value(press).unwrap())
            .await;

        Picked {
            requests: telegram.requests(),
            remembered: app.store.song_file(DEAD_DANCE).await.unwrap(),
        }
    }

    #[cfg(unix)]
    struct Picked {
        requests: Vec<String>,
        remembered: Option<String>,
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_song_from_soundcloud_says_so_and_is_not_taken_for_the_original() {
        let answers = vec![DONE, DONE, AUDIO_SENT, DONE];
        let picked = picked_when_turned_away("Король и Шут – Лесник · 3:12", answers).await;

        let audio = picked
            .requests
            .iter()
            .find(|request| method(request) == "sendAudio")
            .expect("no audio was sent");
        assert!(audio.contains(texts::MUSIC_FROM_SOUNDCLOUD), "{audio}");
        assert_eq!(picked.remembered, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_song_that_no_source_gives_is_told_about() {
        let answers = vec![DONE, DONE, DONE];
        let picked = picked_when_turned_away("Хтось – Щось · 3:12", answers).await;

        let last = picked.requests.last().unwrap();
        assert_eq!(method(last), "editMessageText");
        assert_eq!(
            body(last)["text"],
            texts::MUSIC_REFUSED.replace("{song}", "Хтось – Щось · 3:12")
        );
    }

    #[tokio::test]
    async fn a_second_press_while_a_song_is_fetched_is_told_to_wait() {
        let telegram = serve(vec![DONE]).await;
        let (app, _dir) = app(&telegram, &serve(vec![]).await).await;
        let _fetching = app.claim_song_list(-100, 9).unwrap();

        app.handle_callback(press("song:uiK5NT9yQBQ")).await;

        let requests = telegram.requests();
        assert_eq!(methods(&telegram), ["answerCallbackQuery"]);
        assert_eq!(body(&requests[0])["text"], texts::MUSIC_ALREADY_LOADING);
    }

    #[tokio::test]
    async fn a_press_in_a_chat_the_owner_did_not_allow_does_nothing() {
        let telegram = serve(vec![DONE]).await;
        let (app, _dir) = app_with_admin(&telegram, &serve(vec![]).await).await;
        app.store.set_song_file(DEAD_DANCE, "file-1").await.unwrap();

        app.handle_callback(press("song:uiK5NT9yQBQ")).await;

        assert_eq!(methods(&telegram), ["answerCallbackQuery"]);
    }

    #[tokio::test]
    async fn a_press_in_an_allowed_chat_is_served() {
        let telegram = serve(vec![DONE, DONE, AUDIO_SENT, DONE]).await;
        let (app, _dir) = app_with_admin(&telegram, &serve(vec![]).await).await;
        app.store.request_access(-100, "Group").await.unwrap();
        app.store.set_access(-100, Status::Allowed).await.unwrap();
        app.store.set_song_file(DEAD_DANCE, "file-1").await.unwrap();

        app.handle_callback(press("song:uiK5NT9yQBQ")).await;

        assert!(methods(&telegram).contains(&"sendAudio".to_owned()));
    }

    #[tokio::test]
    async fn a_forged_song_button_is_not_a_song() {
        // It falls through to the button that removes an answer, which it is not either.
        let telegram = serve(vec![DONE]).await;
        let (app, _dir) = app(&telegram, &serve(vec![]).await).await;

        app.handle_callback(press("song:../../etc/passwd")).await;

        assert_eq!(methods(&telegram), ["answerCallbackQuery"]);
    }
}
