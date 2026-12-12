//! `/q`: turns the message it answers into a sticker that looks like a quote.
//! `/qs` and `/qd` keep such stickers in a sticker pack of the group.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use frankenstein::AsyncTelegramApi;
use frankenstein::input_file::FileUpload;
use frankenstein::methods::{
    AddStickerToSetParams, CreateNewStickerSetParams, DeleteStickerFromSetParams, GetChatParams,
    GetCustomEmojiStickersParams, GetFileParams, GetUserProfilePhotosParams, SendStickerParams,
};
use frankenstein::stickers::{InputSticker, Sticker, StickerFormat};
use frankenstein::types::{Chat, ChatType, Message, MessageOrigin, User};
use tracing::{debug, info, warn};

use crate::app::App;
use crate::handlers::download::text_of;
use crate::quote::{self, Author, Content, Quote, Status};
use crate::store::Pack;
use crate::telegram::{Target, is_group, reply_html, reply_text, reply_to};
use crate::texts;

/// The most messages one sticker holds.
const MOST_MESSAGES: i32 = 10;
/// The emoji a sticker is filed under in the pack unless `/qs` names one.
const DEFAULT_EMOJI: &str = "💬";
/// Telegram's limit on the title of a sticker pack, in characters.
const LONGEST_TITLE: usize = 64;
/// A photo that takes longer is not worth making the chat wait for.
const PHOTO_TIMEOUT: Duration = Duration::from_secs(10);

/// What one message says and who says it, before any photo is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Said {
    /// Tells authors apart and colors the name; made up for those without an account.
    author_id: i64,
    name: String,
    /// The account to ask for a profile photo and an emoji status, if the
    /// author is a person.
    user: Option<u64>,
    /// The tag the author carries in this group, or their title as an admin.
    tag: Option<String>,
    text: String,
}

/// `/q`: answers with a sticker of the message the command replies to.
pub async fn make(app: &App, message: &Message) -> Result<()> {
    let Some(replied) = message.reply_to_message.as_deref() else {
        return Ok(reply_text(&app.bot, message, texts::QUOTE_USAGE).await?);
    };

    let command = text_of(message);
    let ids = chosen(
        replied.message_id,
        span(command),
        &left_out(command),
        message.message_id,
    );
    let mut messages = Vec::with_capacity(ids.len());
    if ids.contains(&replied.message_id) {
        messages.push((replied.message_id, said(replied)));
    }
    let others: Vec<i32> = ids
        .into_iter()
        .filter(|id| *id != replied.message_id)
        .collect();
    if !others.is_empty() {
        messages.extend(neighbors(app, message, &others).await);
        messages.sort_by_key(|(id, _)| *id);
    }
    if messages.is_empty() {
        return Ok(reply_text(&app.bot, message, texts::QUOTE_USAGE).await?);
    }

    let count = messages.len();
    let quotes = with_photos(app, messages).await;
    if let Err(error) = send(app, message, quotes).await {
        warn!(chat = message.chat.id, "no quote sticker: {error:#}");
        return Ok(reply_text(&app.bot, message, texts::QUOTE_FAILED).await?);
    }
    info!(chat = message.chat.id, messages = count, "quoted");
    Ok(())
}

/// `/qs`: adds the sticker the command replies to to the pack of the group.
pub async fn save(app: &App, message: &Message) -> Result<()> {
    if !is_group(message) {
        return Ok(reply_text(&app.bot, message, texts::GROUP_ONLY).await?);
    }
    let own_sticker = message
        .reply_to_message
        .as_deref()
        .filter(|replied| {
            replied
                .from
                .as_ref()
                .is_some_and(|from| from.id == app.bot_id)
        })
        .and_then(|replied| replied.sticker.as_deref())
        .filter(|sticker| !sticker.is_animated && !sticker.is_video);
    let (Some(sticker), Some(sender)) = (own_sticker, message.from.as_deref()) else {
        return Ok(reply_text(&app.bot, message, texts::SAVE_USAGE).await?);
    };

    let chat_id = message.chat.id;
    let input = InputSticker::builder()
        .sticker(FileUpload::String(sticker.file_id.clone()))
        .format(StickerFormat::Static)
        .emoji_list(vec![emoji(text_of(message)).to_owned()])
        .build();

    let (pack, added) = if let Some(pack) = app.store.pack(chat_id).await? {
        let params = AddStickerToSetParams::builder()
            .user_id(pack.owner_id)
            .name(&pack.name)
            .sticker(input)
            .build();
        let added = app.bot.add_sticker_to_set(&params).await;
        (pack, added)
    } else {
        // The pack belongs to whoever saves the first sticker.
        let pack = Pack {
            name: pack_name(chat_id, &app.bot_username),
            owner_id: sender.id,
        };
        let params = CreateNewStickerSetParams::builder()
            .user_id(pack.owner_id)
            .name(&pack.name)
            .title(pack_title(message.chat.title.as_deref()))
            .stickers(vec![input])
            .build();
        let created = app.bot.create_new_sticker_set(&params).await;
        if created.is_ok() {
            app.store.set_pack(chat_id, &pack).await?;
            info!(chat = chat_id, pack = pack.name, "sticker pack started");
        }
        (pack, created)
    };

    if let Err(error) = added {
        warn!(
            chat = chat_id,
            pack = pack.name,
            "sticker not saved: {error}"
        );
        return Ok(reply_text(&app.bot, message, texts::SAVE_FAILED).await?);
    }
    let link = format!("https://t.me/addstickers/{}", pack.name);
    Ok(reply_html(&app.bot, message, &texts::SAVED.replace("{link}", &link)).await?)
}

/// `/qd`: removes the sticker the command replies to from the pack of the group.
pub async fn drop_saved(app: &App, message: &Message) -> Result<()> {
    if !is_group(message) {
        return Ok(reply_text(&app.bot, message, texts::GROUP_ONLY).await?);
    }
    let pack = pack_name(message.chat.id, &app.bot_username);
    let from_pack = |sticker: &&Sticker| sticker.set_name.as_deref() == Some(pack.as_str());
    let Some(sticker) = message
        .reply_to_message
        .as_deref()
        .and_then(|replied| replied.sticker.as_deref())
        .filter(from_pack)
    else {
        return Ok(reply_text(&app.bot, message, texts::DROP_USAGE).await?);
    };

    let params = DeleteStickerFromSetParams::builder()
        .sticker(&sticker.file_id)
        .build();
    let text = match app.bot.delete_sticker_from_set(&params).await {
        Ok(_) => texts::DROPPED,
        Err(error) => {
            warn!(chat = message.chat.id, pack, "sticker not removed: {error}");
            texts::DROP_FAILED
        }
    };
    Ok(reply_text(&app.bot, message, text).await?)
}

/// The messages with these `ids`, which stand next to the one replied to.
/// The Bot API cannot fetch a message by its id, so this takes the bot's other
/// connection, and a supergroup: elsewhere ids are not the chat's own.
async fn neighbors(app: &App, message: &Message, ids: &[i32]) -> Vec<(i32, Said)> {
    let (Some(members), ChatType::Supergroup) = (&app.members, message.chat.type_field) else {
        return Vec::new();
    };

    match members.messages(message.chat.id, ids).await {
        Ok(found) => found
            .into_iter()
            .map(|found| {
                let text = match found.text.trim() {
                    "" => texts::QUOTED_OTHER.to_owned(),
                    text => text.to_owned(),
                };
                let said = Said {
                    author_id: found.author_id,
                    name: found.name,
                    user: found.user,
                    tag: found.tag,
                    text,
                };
                (found.id, said)
            })
            .collect(),
        Err(error) => {
            warn!(
                chat = message.chat.id,
                "neighbor messages not fetched: {error:#}"
            );
            Vec::new()
        }
    }
}

/// Turns what was said into quotes, each with the photo and the emoji status
/// of its author.
async fn with_photos(app: &App, messages: Vec<(i32, Said)>) -> Vec<Quote> {
    type Looks = (Option<Arc<[u8]>>, Option<Status>);
    let mut known: HashMap<u64, Looks> = HashMap::new();
    let mut quotes = Vec::with_capacity(messages.len());

    for (_, said) in messages {
        let (photo, status) = match said.user {
            Some(user) if known.contains_key(&user) => known[&user].clone(),
            Some(user) => {
                let looks = (photo(app, user).await, status(app, user).await);
                known.insert(user, looks.clone());
                looks
            }
            None => (None, None),
        };
        quotes.push(Quote {
            author: Author {
                id: said.author_id,
                name: said.name,
                photo,
                tag: said.tag,
                status,
            },
            content: Content::Text(said.text),
        });
    }
    quotes
}

/// The emoji the user set as their status, as a picture. `None` if they set
/// none or it cannot be had.
async fn status(app: &App, user: u64) -> Option<Status> {
    let params = GetChatParams::builder()
        .chat_id(i64::try_from(user).ok()?)
        .build();
    let profile = match app.bot.get_chat(&params).await {
        Ok(response) => response.result,
        Err(error) => {
            debug!(user, "no profile: {error}");
            return None;
        }
    };
    let emoji = profile.emoji_status_custom_emoji_id?;

    let params = GetCustomEmojiStickersParams::builder()
        .custom_emoji_ids(vec![emoji])
        .build();
    let found = match app.bot.get_custom_emoji_stickers(&params).await {
        Ok(response) => response.result,
        Err(error) => {
            debug!(user, "no emoji status: {error}");
            return None;
        }
    };
    let emoji = found.into_iter().next()?;
    // An emoji that moves is a film or a drawing program; its preview is a picture.
    let picture = if emoji.is_animated || emoji.is_video {
        emoji.thumbnail?.file_id
    } else {
        emoji.file_id
    };
    Some(Status {
        image: file(app, &picture).await?,
        tinted: emoji.needs_repainting == Some(true),
    })
}

/// The profile photo of the user in its smallest size, which is plenty for
/// the circle on a sticker. `None` if there is none or it cannot be had.
async fn photo(app: &App, user: u64) -> Option<Arc<[u8]>> {
    let params = GetUserProfilePhotosParams::builder()
        .user_id(user)
        .limit(1)
        .build();
    let photos = match app.bot.get_user_profile_photos(&params).await {
        Ok(response) => response.result.photos,
        Err(error) => {
            debug!(user, "no profile photos: {error}");
            return None;
        }
    };
    // The sizes of a photo come smallest first.
    let smallest = photos.first()?.first()?;
    file(app, &smallest.file_id).await
}

/// What Telegram keeps under `file_id`. `None` if it cannot be had in time.
async fn file(app: &App, file_id: &str) -> Option<Arc<[u8]>> {
    let params = GetFileParams::builder().file_id(file_id).build();
    let path = app.bot.get_file(&params).await.ok()?.result.file_path?;
    let fetched = async {
        let response = app
            .bot
            .http()
            .get(app.bot.file_url(&path))
            .timeout(PHOTO_TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        response.bytes().await
    };
    match fetched.await {
        Ok(bytes) => Some(Arc::from(&bytes[..])),
        Err(error) => {
            debug!(file_id, "file not fetched: {error}");
            None
        }
    }
}

/// Draws the sticker and sends it in answer to `message`.
async fn send(app: &App, message: &Message, quotes: Vec<Quote>) -> Result<()> {
    // Drawing takes the processor for a moment: not on the thread that serves every chat.
    let sticker = tokio::task::spawn_blocking(move || quote::render(&quotes))
        .await
        .context("drawing the sticker was cut short")??;

    // The Bot API client uploads files from the disk.
    let file = tempfile::Builder::new()
        .prefix("quote-")
        .suffix(".webp")
        .tempfile()
        .context("cannot create a file for the sticker")?;
    tokio::fs::write(file.path(), &sticker.webp)
        .await
        .context("cannot write the sticker")?;

    let target = Target::of(message);
    let params = SendStickerParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .sticker(file.path().to_path_buf())
        .reply_parameters(reply_to(message))
        .build();
    app.bot.send_sticker(&params).await?;
    Ok(())
}

/// How many messages `/q` asks for: "/q 3" is the one replied to and two
/// after it, "/q -3" the one replied to and two before it.
fn span(command: &str) -> i32 {
    let asked = command
        .split_whitespace()
        .nth(1)
        .and_then(|word| word.parse::<i32>().ok())
        .unwrap_or(1);
    match asked {
        0 => 1,
        asked => asked.clamp(-MOST_MESSAGES, MOST_MESSAGES),
    }
}

/// The positions `/q` asks to leave out: every number after the span, as
/// written. "/q 5 2 4" is five messages without the second and the fourth.
fn left_out(command: &str) -> Vec<usize> {
    command
        .split_whitespace()
        .skip(2)
        .filter_map(|word| word.parse::<usize>().ok())
        .filter(|position| *position > 0)
        .collect()
}

/// The ids of the messages a `span` takes in from the one `replied` to, from
/// the top down, without those whose place, counted from one, is `left_out`,
/// and never reaching the `command` itself.
fn chosen(replied: i32, span: i32, left_out: &[usize], command: i32) -> Vec<i32> {
    let others = span.abs() - 1;
    let first = if span > 0 { replied } else { replied - others };
    (first..=first + others)
        .enumerate()
        .filter(|(place, _)| !left_out.contains(&(place + 1)))
        .map(|(_, id)| id)
        .filter(|id| (1..command).contains(id))
        .collect()
}

/// What `message` says and who says it. A forwarded message is quoted as its
/// original author's.
fn said(message: &Message) -> Said {
    let (author_id, name, user) = match message.forward_origin.as_deref() {
        Some(MessageOrigin::User(origin)) => person(&origin.sender_user),
        Some(MessageOrigin::HiddenUser(origin)) => {
            let name = origin.sender_user_name.clone();
            (id_of_name(&name), name, None)
        }
        Some(MessageOrigin::Chat(origin)) => chat(&origin.sender_chat),
        Some(MessageOrigin::Channel(origin)) => chat(&origin.chat),
        // Anonymous admins and channels write on behalf of a chat.
        None => match (message.sender_chat.as_deref(), message.from.as_deref()) {
            (Some(sender), _) => chat(sender),
            (None, Some(sender)) => person(sender),
            (None, None) => (0, String::new(), None),
        },
    };
    // The tag belongs to whoever sent the message here, not to whom it is forwarded from.
    let tag = match message.forward_origin {
        Some(_) => None,
        None => message.sender_tag.clone(),
    };
    Said {
        author_id,
        name,
        user,
        tag,
        text: content(message),
    }
}

fn person(user: &User) -> (i64, String, Option<u64>) {
    let name = match &user.last_name {
        Some(last_name) => format!("{} {last_name}", user.first_name),
        None => user.first_name.clone(),
    };
    let id = i64::try_from(user.id).unwrap_or_default();
    (id, name, Some(user.id))
}

fn chat(chat: &Chat) -> (i64, String, Option<u64>) {
    let name = chat
        .title
        .clone()
        .or_else(|| chat.first_name.clone())
        .unwrap_or_default();
    (chat.id, name, None)
}

/// A stand-in id for an author known only by name, the same for the same name.
fn id_of_name(name: &str) -> i64 {
    // FNV-1a: small, and the same on every run, which a `HashMap`'s hasher is not.
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    i64::from_ne_bytes(hash.to_ne_bytes())
}

/// The words of `message`, or a word for what it holds instead of words.
fn content(message: &Message) -> String {
    let text = text_of(message).trim();
    if !text.is_empty() {
        return text.to_owned();
    }
    if let Some(sticker) = &message.sticker {
        return match &sticker.emoji {
            Some(emoji) => format!("{emoji} {}", texts::QUOTED_STICKER),
            None => texts::QUOTED_STICKER.to_owned(),
        };
    }

    let kind = if message.photo.is_some() {
        texts::QUOTED_PHOTO
    } else if message.animation.is_some() {
        texts::QUOTED_ANIMATION
    } else if message.video.is_some() {
        texts::QUOTED_VIDEO
    } else if message.voice.is_some() {
        texts::QUOTED_VOICE
    } else if message.video_note.is_some() {
        texts::QUOTED_VIDEO_NOTE
    } else if message.audio.is_some() {
        texts::QUOTED_AUDIO
    } else if message.document.is_some() {
        texts::QUOTED_DOCUMENT
    } else if message.poll.is_some() {
        texts::QUOTED_POLL
    } else {
        texts::QUOTED_OTHER
    };
    kind.to_owned()
}

/// The name of the sticker pack of a group: Telegram wants it to end with the bot's name.
fn pack_name(chat_id: i64, bot_username: &str) -> String {
    format!("quotes_{}_by_{bot_username}", chat_id.unsigned_abs())
}

/// The title of the sticker pack of a group, within Telegram's 64 characters.
fn pack_title(chat_title: Option<&str>) -> String {
    let Some(title) = chat_title.map(str::trim).filter(|title| !title.is_empty()) else {
        return texts::PACK_TITLE_ALONE.to_owned();
    };
    let ending = format!(" · {}", texts::PACK_TITLE);
    let room = LONGEST_TITLE - ending.chars().count();

    match title.char_indices().nth(room) {
        // One character of the room goes to the ellipsis.
        Some(_) => {
            let kept: String = title.chars().take(room - 1).collect();
            format!("{kept}…{ending}")
        }
        None => format!("{title}{ending}"),
    }
}

/// The emoji `/qs` names, or the usual one.
fn emoji(command: &str) -> &str {
    command
        .split_whitespace()
        .nth(1)
        .filter(|word| !word.chars().any(char::is_alphanumeric))
        .unwrap_or(DEFAULT_EMOJI)
}

#[cfg(test)]
mod tests {
    use frankenstein::types::Message;

    use super::{Said, chosen, emoji, left_out, pack_name, pack_title, said, span};
    use crate::store::Pack;
    use crate::testing::{
        DONE, SENT, app, body, group_message, group_reply, method, private_message, serve,
    };
    use crate::texts;

    const GROUP: &str = r#"{"id":-100,"type":"supergroup","title":"Group"}"#;
    const NO_PHOTOS: (u16, &str) = (200, r#"{"ok":true,"result":{"total_count":0,"photos":[]}}"#);
    const REFUSED: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: PEER_ID_INVALID"}"#,
    );
    /// The profile of a user who set no emoji status.
    const NO_STATUS: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"id":6,"type":"private","first_name":"Bob",
        "accepted_gift_types":{"unlimited_gifts":true,"limited_gifts":true,
        "unique_gifts":true,"premium_subscription":true,"gifts_from_channels":true}}}"#,
    );
    /// The profile of a user whose status is the custom emoji 77.
    const WITH_STATUS: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"id":6,"type":"private","first_name":"Bob",
        "emoji_status_custom_emoji_id":"77",
        "accepted_gift_types":{"unlimited_gifts":true,"limited_gifts":true,
        "unique_gifts":true,"premium_subscription":true,"gifts_from_channels":true}}}"#,
    );

    /// A message in the group, with `rest` as its other fields.
    fn in_group(rest: &str) -> String {
        format!(r#"{{"message_id":3,"date":1700000000,"chat":{GROUP},{rest}}}"#)
    }

    fn parsed(rest: &str) -> Message {
        serde_json::from_str(&in_group(rest)).unwrap()
    }

    /// What Bob wrote in the group.
    fn from_bob(text: &str) -> String {
        in_group(&format!(
            r#""from":{{"id":6,"is_bot":false,"first_name":"Bob","last_name":"Stone"}},"text":"{text}""#
        ))
    }

    /// A sticker in the group sent by the user `sender`, from the pack `set` if any.
    fn sticker(sender: u64, set: Option<&str>) -> String {
        let set = set.map_or_else(String::new, |name| format!(r#","set_name":"{name}""#));
        in_group(&format!(
            r#""from":{{"id":{sender},"is_bot":true,"first_name":"Bot"}},"sticker":{{
            "file_id":"quote-file","file_unique_id":"u","type":"regular","width":512,
            "height":120,"is_animated":false,"is_video":false{set}}}"#
        ))
    }

    #[test]
    fn the_span_is_the_number_after_the_command() {
        for (command, expected) in [
            ("/q", 1),
            ("/q 3", 3),
            ("/q -3", -3),
            ("/q@multi_bot 2", 2),
            ("/q 0", 1),
            ("/q red", 1),
            ("/q 99", 10),
            ("/q -99", -10),
        ] {
            assert_eq!(span(command), expected, "{command}");
        }
    }

    #[test]
    fn the_numbers_after_the_span_are_positions_to_leave_out() {
        assert_eq!(left_out("/q 3 2"), [2]);
        assert_eq!(left_out("/q 5 2 4"), [2, 4]);
        assert_eq!(left_out("/q 3"), [] as [usize; 0]);
        assert_eq!(left_out("/q"), [] as [usize; 0]);
        assert_eq!(left_out("/q 3 2 2 9 -1 abc 0"), [2, 2, 9]);
    }

    #[test]
    fn a_span_reaches_forward_or_back_without_what_is_left_out() {
        assert_eq!(chosen(50, 1, &[], 60), [50]);
        assert_eq!(chosen(50, 3, &[], 60), [50, 51, 52]);
        assert_eq!(chosen(50, -3, &[], 60), [48, 49, 50]);
        assert_eq!(chosen(50, 3, &[2], 60), [50, 52]);
        assert_eq!(
            chosen(50, -3, &[1], 60),
            [49, 50],
            "positions count from the top"
        );
        assert_eq!(chosen(50, 5, &[2, 4], 60), [50, 52, 54]);
        assert_eq!(chosen(50, 3, &[2, 2, 9], 60), [50, 52], "junk is ignored");
        assert_eq!(
            chosen(58, 5, &[], 60),
            [58, 59],
            "the command is not quoted"
        );
        assert_eq!(chosen(2, -5, &[], 60), [1, 2], "ids start at one");
        assert_eq!(chosen(50, 1, &[1], 60), [] as [i32; 0]);
    }

    #[test]
    fn a_message_is_quoted_under_the_full_name_of_its_sender() {
        assert_eq!(
            said(&serde_json::from_str(&from_bob("привіт")).unwrap()),
            Said {
                author_id: 6,
                name: "Bob Stone".to_owned(),
                user: Some(6),
                tag: None,
                text: "привіт".to_owned(),
            }
        );
    }

    #[test]
    fn the_tag_of_the_sender_is_quoted_but_not_under_a_forwarded_message() {
        let tagged = parsed(
            r#""from":{"id":6,"is_bot":false,"first_name":"Bob"},"sender_tag":"бос",
            "text":"привіт""#,
        );
        assert_eq!(said(&tagged).tag.as_deref(), Some("бос"));

        let forwarded = parsed(
            r#""from":{"id":6,"is_bot":false,"first_name":"Bob"},"sender_tag":"бос",
            "text":"мудра думка","forward_origin":{"type":"user","date":1700000000,
            "sender_user":{"id":8,"is_bot":false,"first_name":"Cat"}}"#,
        );
        assert_eq!(said(&forwarded).tag, None);
    }

    #[test]
    fn a_forwarded_message_is_quoted_as_its_original_author() {
        let forwarded = parsed(
            r#""from":{"id":6,"is_bot":false,"first_name":"Bob"},"text":"мудра думка",
            "forward_origin":{"type":"user","date":1,"sender_user":
            {"id":8,"is_bot":false,"first_name":"Olena"}}"#,
        );
        let quoted = said(&forwarded);
        assert_eq!(
            (quoted.author_id, quoted.name.as_str(), quoted.user),
            (8, "Olena", Some(8))
        );

        let hidden = parsed(
            r#""from":{"id":6,"is_bot":false,"first_name":"Bob"},"text":"мудра думка",
            "forward_origin":{"type":"hidden_user","date":1,"sender_user_name":"Таємний Гість"}"#,
        );
        let quoted = said(&hidden);
        assert_eq!((quoted.name.as_str(), quoted.user), ("Таємний Гість", None));

        let channel = parsed(
            r#""from":{"id":6,"is_bot":false,"first_name":"Bob"},"text":"новина",
            "forward_origin":{"type":"channel","date":1,"message_id":4,
            "chat":{"id":-1009,"type":"channel","title":"Новини"}}"#,
        );
        let quoted = said(&channel);
        assert_eq!(
            (quoted.author_id, quoted.name.as_str(), quoted.user),
            (-1009, "Новини", None)
        );
    }

    #[test]
    fn those_hidden_under_one_name_are_one_author_and_differ_from_another() {
        let hidden = |name: &str| {
            said(&parsed(&format!(
                r#""text":"x","forward_origin":{{"type":"hidden_user","date":1,"sender_user_name":"{name}"}}"#
            )))
            .author_id
        };
        assert_eq!(hidden("Гість"), hidden("Гість"));
        assert_ne!(hidden("Гість"), hidden("Інший"));
    }

    #[test]
    fn a_message_sent_on_behalf_of_a_chat_is_quoted_as_the_chat() {
        let anonymous = parsed(
            r#""from":{"id":1087968824,"is_bot":true,"first_name":"Group"},
            "sender_chat":{"id":-100,"type":"supergroup","title":"Group"},"text":"оголошення""#,
        );
        let quoted = said(&anonymous);
        assert_eq!(
            (quoted.author_id, quoted.name.as_str(), quoted.user),
            (-100, "Group", None)
        );
    }

    #[test]
    fn a_message_without_text_is_quoted_by_its_caption_or_by_what_it_is() {
        let from = r#""from":{"id":6,"is_bot":false,"first_name":"Bob"}"#;
        let photo = r#""photo":[{"file_id":"p","file_unique_id":"u","width":90,"height":90}]"#;
        let voice = r#""voice":{"file_id":"v","file_unique_id":"u","duration":3}"#;

        let captioned = parsed(&format!(r#"{from},{photo},"caption":"мій кіт""#));
        assert_eq!(said(&captioned).text, "мій кіт");
        assert_eq!(
            said(&parsed(&format!("{from},{photo}"))).text,
            texts::QUOTED_PHOTO
        );
        assert_eq!(
            said(&parsed(&format!("{from},{voice}"))).text,
            texts::QUOTED_VOICE
        );
        assert_eq!(said(&parsed(from)).text, texts::QUOTED_OTHER);
    }

    #[test]
    fn the_pack_of_a_group_is_named_after_the_group_and_the_bot() {
        assert_eq!(
            pack_name(-100_123, "multi_bot"),
            "quotes_100123_by_multi_bot"
        );
        assert_eq!(pack_title(Some("Дуля з маком")), "Дуля з маком · цитати");
        assert_eq!(pack_title(None), "Цитати");

        let long = pack_title(Some(&"я".repeat(100)));
        assert_eq!(long.chars().count(), 64);
        assert!(long.ends_with("… · цитати"), "{long}");
    }

    #[test]
    fn the_emoji_of_a_saved_sticker_can_be_chosen() {
        assert_eq!(emoji("/qs"), "💬");
        assert_eq!(emoji("/qs 💜"), "💜");
        assert_eq!(emoji("/qs@multi_bot 🇺🇦 і ще щось"), "🇺🇦");
        assert_eq!(emoji("/qs heart"), "💬");
        assert_eq!(emoji("/qs 5"), "💬");
    }

    #[tokio::test]
    async fn a_reply_with_q_is_answered_with_a_sticker() {
        let telegram = serve(vec![NO_PHOTOS, NO_STATUS, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "getUserProfilePhotos");
        assert_eq!(body(&requests[0])["user_id"], 6);
        assert_eq!(method(&requests[1]), "getChat");
        assert_eq!(body(&requests[1])["chat_id"], 6);
        let requests = &requests[1..];
        assert_eq!(method(&requests[1]), "sendSticker");
        for part in [
            "name=\"chat_id\"\r\n\r\n-100\r\n",
            "name=\"sticker\"; filename=\"",
            "WEBP",
            "\"message_id\":7",
        ] {
            assert!(requests[1].contains(part), "{part:?} is missing");
        }
    }

    #[tokio::test]
    async fn the_photo_of_the_author_is_fetched_for_the_sticker() {
        const PHOTOS: (u16, &str) = (
            200,
            r#"{"ok":true,"result":{"total_count":1,"photos":[[
            {"file_id":"small","file_unique_id":"s","width":160,"height":160},
            {"file_id":"large","file_unique_id":"l","width":640,"height":640}]]}}"#,
        );
        const FILE: (u16, &str) = (
            200,
            r#"{"ok":true,"result":{"file_id":"small","file_unique_id":"s","file_path":"photos/file_1.jpg"}}"#,
        );
        // Not a picture: the sticker is made all the same, with a letter in the circle.
        const PICTURE: (u16, &str) = (200, "not a picture");
        let telegram = serve(vec![PHOTOS, FILE, PICTURE, NO_STATUS, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(body(&requests[1])["file_id"], "small");
        assert!(
            requests[2].starts_with("GET /file/bot1:test/photos/file_1.jpg HTTP/1.1\r\n"),
            "{}",
            requests[2]
        );
        assert_eq!(method(&requests[4]), "sendSticker");
    }

    #[tokio::test]
    async fn the_emoji_status_of_the_author_is_fetched_for_the_sticker() {
        const EMOJI: (u16, &str) = (
            200,
            r#"{"ok":true,"result":[{"file_id":"emoji","file_unique_id":"e",
            "type":"custom_emoji","width":100,"height":100,"is_animated":false,
            "is_video":false,"custom_emoji_id":"77","needs_repainting":true}]}"#,
        );
        const FILE: (u16, &str) = (
            200,
            r#"{"ok":true,"result":{"file_id":"emoji","file_unique_id":"e","file_path":"stickers/file_2.webp"}}"#,
        );
        // Not a picture: the sticker is made all the same, without the status.
        const PICTURE: (u16, &str) = (200, "not a picture");
        let telegram = serve(vec![NO_PHOTOS, WITH_STATUS, EMOJI, FILE, PICTURE, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 6);
        assert_eq!(method(&requests[2]), "getCustomEmojiStickers");
        assert_eq!(body(&requests[2])["custom_emoji_ids"][0], "77");
        assert_eq!(body(&requests[3])["file_id"], "emoji");
        assert!(
            requests[4].starts_with("GET /file/bot1:test/stickers/file_2.webp HTTP/1.1\r\n"),
            "{}",
            requests[4]
        );
        assert_eq!(method(&requests[5]), "sendSticker");
    }

    #[tokio::test]
    async fn an_emoji_status_that_moves_is_drawn_from_its_preview() {
        const EMOJI: (u16, &str) = (
            200,
            r#"{"ok":true,"result":[{"file_id":"film","file_unique_id":"e",
            "type":"custom_emoji","width":100,"height":100,"is_animated":false,
            "is_video":true,"custom_emoji_id":"77","thumbnail":{"file_id":"preview",
            "file_unique_id":"p","width":100,"height":100}}]}"#,
        );
        let telegram = serve(vec![NO_PHOTOS, WITH_STATUS, EMOJI, REFUSED, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(method(&requests[3]), "getFile");
        assert_eq!(body(&requests[3])["file_id"], "preview");
        assert_eq!(method(&requests[4]), "sendSticker");
    }

    #[tokio::test]
    async fn q_that_answers_nothing_explains_itself() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("/q")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], texts::QUOTE_USAGE);
    }

    #[tokio::test]
    async fn leaving_out_every_message_answers_with_the_usage() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q 1 1", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        assert_eq!(body(&requests[0])["text"], texts::QUOTE_USAGE);
    }

    #[tokio::test]
    async fn a_message_that_is_not_left_out_is_still_quoted() {
        let telegram = serve(vec![NO_PHOTOS, NO_STATUS, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q 3 2", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[2]), "sendSticker");
    }

    #[tokio::test]
    async fn a_sticker_telegram_refuses_is_apologized_for() {
        let telegram = serve(vec![NO_PHOTOS, NO_STATUS, REFUSED, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/q", &from_bob("привіт"))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(body(&requests[3])["text"], texts::QUOTE_FAILED);
    }

    #[tokio::test]
    async fn the_first_saved_sticker_starts_the_pack_of_the_group() {
        let telegram = serve(vec![DONE, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/qs 💜", &sticker(1, None))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "createNewStickerSet");
        let created = body(&requests[0]);
        assert_eq!(created["user_id"], 5, "the one who saved owns the pack");
        assert_eq!(created["name"], "quotes_100_by_multi_bot");
        assert_eq!(created["title"], "Group · цитати");
        assert_eq!(created["stickers"][0]["sticker"], "quote-file");
        assert_eq!(created["stickers"][0]["format"], "static");
        assert_eq!(created["stickers"][0]["emoji_list"][0], "💜");

        let answer = body(&requests[1])["text"].as_str().unwrap().to_owned();
        assert!(
            answer.contains("https://t.me/addstickers/quotes_100_by_multi_bot"),
            "{answer}"
        );
        assert_eq!(
            app.store.pack(-100).await.unwrap(),
            Some(Pack {
                name: "quotes_100_by_multi_bot".to_owned(),
                owner_id: 5,
            })
        );
    }

    #[tokio::test]
    async fn later_stickers_are_added_to_the_pack_on_behalf_of_its_owner() {
        let telegram = serve(vec![DONE, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;
        let pack = Pack {
            name: "quotes_100_by_multi_bot".to_owned(),
            owner_id: 8,
        };
        app.store.set_pack(-100, &pack).await.unwrap();

        app.handle(group_reply("/qs", &sticker(1, None))).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "addStickerToSet");
        let added = body(&requests[0]);
        assert_eq!(added["user_id"], 8);
        assert_eq!(added["name"], "quotes_100_by_multi_bot");
        assert_eq!(added["sticker"]["sticker"], "quote-file");
        assert_eq!(added["sticker"]["emoji_list"][0], "💬");
        assert_eq!(app.store.pack(-100).await.unwrap(), Some(pack));
    }

    #[tokio::test]
    async fn a_pack_telegram_refuses_to_start_is_not_remembered() {
        let telegram = serve(vec![REFUSED, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_reply("/qs", &sticker(1, None))).await;

        let requests = telegram.requests();
        assert_eq!(body(&requests[1])["text"], texts::SAVE_FAILED);
        assert_eq!(app.store.pack(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn only_stickers_the_bot_made_are_saved() {
        for (command, expected) in [
            (group_reply("/qs", &sticker(6, None)), texts::SAVE_USAGE),
            (group_reply("/qs", &from_bob("привіт")), texts::SAVE_USAGE),
            (group_message("/qs"), texts::SAVE_USAGE),
            (private_message("/qs"), texts::GROUP_ONLY),
        ] {
            let telegram = serve(vec![SENT]).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app(&telegram, &rates).await;

            app.handle(command).await;

            let requests = telegram.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(body(&requests[0])["text"], expected);
        }
    }

    #[tokio::test]
    async fn a_sticker_of_the_pack_is_removed_from_it() {
        let telegram = serve(vec![DONE, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        let from_the_pack = sticker(6, Some("quotes_100_by_multi_bot"));
        app.handle(group_reply("/qd", &from_the_pack)).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "deleteStickerFromSet");
        assert_eq!(body(&requests[0])["sticker"], "quote-file");
        assert_eq!(body(&requests[1])["text"], texts::DROPPED);
    }

    #[tokio::test]
    async fn only_stickers_of_the_pack_of_this_group_are_removed() {
        for (command, expected) in [
            (
                group_reply("/qd", &sticker(6, Some("cats_by_other_bot"))),
                texts::DROP_USAGE,
            ),
            (group_reply("/qd", &sticker(1, None)), texts::DROP_USAGE),
            (group_message("/qd"), texts::DROP_USAGE),
            (private_message("/qd"), texts::GROUP_ONLY),
        ] {
            let telegram = serve(vec![SENT]).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app(&telegram, &rates).await;

            app.handle(command).await;

            let requests = telegram.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(body(&requests[0])["text"], expected);
        }
    }
}
