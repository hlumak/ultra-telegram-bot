//! Трохим in a group: remembers what is said and answers when he is called.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use frankenstein::AsyncTelegramApi;
use frankenstein::methods::SetMessageReactionParams;
use frankenstein::types::{
    ChatAction, ChatType, Message, MessageEntity, MessageEntityType, ReactionType,
    ReactionTypeEmoji,
};
use serde_json::{Value, json};
use tracing::{debug, error, info, warn};

use crate::app::{App, Talk};
use crate::ears::Ears;
use crate::frames;
use crate::handlers::access;
use crate::handlers::download::text_of;
use crate::llm::{Call, Llm, Reply, Step};
use crate::members::Members;
use crate::pictures;
use crate::telegram::{self, Target, is_group, reply_plain, with_chat_action};
use crate::texts;
use crate::trokhym::{self, Memory, Outgoing, Replied, Said, Scene};

/// Remembers a plain message of a group and, when it calls Трохим, answers
/// it. A failure is logged and the chat hears nothing: he is not worth an
/// error message.
pub async fn hear(app: &App, message: &Message) {
    let Some(talk) = &app.talk else {
        return;
    };
    let Some((user_id, name)) = speaker(message) else {
        return;
    };
    let Some(shown) = shown(message).filter(|_| is_group(message)) else {
        return;
    };

    let text = text_of(message);
    let chat_id = message.chat.id;
    let replied = replied(app, message).await;
    let line = (talk.memory).hear(chat_id, message.message_id, &name, &shown, replied.as_ref());
    let mut heard = Heard {
        name,
        shown,
        replied,
        line,
    };

    let answers_him = (heard.replied.as_ref()).is_some_and(|replied| replied.author.is_none());
    let names_him = trokhym::names_him(text, &app.bot_username);
    let calls_him = names_him || (answers_him && says_something(talk, message));
    if !calls_him || !talk.memory.call(chat_id, message.message_id) {
        return;
    }
    // Laughter asks for no answer: a word more only spoils the joke.
    if !names_him && trokhym::laughs(text) {
        grin(app, message).await;
        return;
    }
    let now = Instant::now();
    let Some(turn) = talk.memory.begin(chat_id, user_id, now) else {
        if let Some((turn, farewell)) = talk.memory.farewell(chat_id, now) {
            info!(chat = chat_id, "Трохим has had his answers for the hour");
            let _speaking = turn.lock().await;
            leave(app, talk, message, farewell).await;
        }
        return;
    };
    let _turn = Turn {
        memory: &talk.memory,
        chat_id,
    };
    // Whoever called him while he was answering waits here for their turn.
    let _speaking = turn.lock().await;

    // Few messages get this far, and what an answer takes is not to weigh on the rest.
    match Box::pin(answer(app, talk, message, &mut heard)).await {
        Ok(true) => info!(chat = chat_id, user = user_id, "Трохим answered"),
        Ok(false) => talk.memory.uncount(chat_id, now),
        Err(error) => {
            talk.memory.uncount(chat_id, now);
            error!(chat = chat_id, "Трохим could not answer: {error:#}");
        }
    }
}

/// A message of a chat as he hears it.
struct Heard {
    /// Who wrote it.
    name: String,
    /// What it holds, in words.
    shown: String,
    replied: Option<Replied>,
    /// All of this on one line, as `Memory::hear` gives it.
    line: String,
}

impl Heard {
    /// Puts in his memory what was said aloud in `message`, which this is, and
    /// in the one it replies to. Gives its whole line.
    fn retell(&self, talk: &Talk, message: &Message) -> String {
        talk.memory.retell(
            message.chat.id,
            message.message_id,
            &self.name,
            &self.shown,
            self.replied.as_ref(),
        )
    }
}

/// Whether `message` holds something to answer: words, or what he can see or
/// hear in their place. A sticker or a GIF is only a face made at him.
fn says_something(talk: &Talk, message: &Message) -> bool {
    !text_of(message).is_empty()
        || message.photo.is_some()
        || message.video.is_some()
        || message.video_note.is_some()
        || (message.voice.is_some() && talk.ears.is_some())
}

/// Hears a message he remembers as it reads after an edit: whoever adds his
/// name to it calls him.
pub async fn hear_edited(app: &App, message: &Message) {
    let Some(talk) = &app.talk else {
        return;
    };
    let chat_id = message.chat.id;
    // Words are what he hears of an edit, and speech has none to correct.
    let speech = message.voice.is_some() || message.video_note.is_some();
    if speech || !talk.memory.remembers(chat_id, message.message_id) {
        return;
    }
    match access::serves_chat(app, chat_id).await {
        Ok(true) => hear(app, message).await,
        Ok(false) => {}
        Err(error) => error!(chat = chat_id, "an edit was not heard: {error:#}"),
    }
}

/// Who wrote `message`: an id to tell them by and the name he knows them
/// under. `None` if it was a bot. Whoever writes as the group or as a channel
/// comes from Telegram as a bot too, but is a person.
fn speaker(message: &Message) -> Option<(u64, String)> {
    if let Some(chat) = message.sender_chat.as_deref() {
        let name = if chat.id == message.chat.id {
            message.author_signature.as_deref()
        } else {
            chat.title.as_deref()
        };
        let name = name.unwrap_or(trokhym::ANONYMOUS).to_owned();
        return Some((chat.id.unsigned_abs(), name));
    }
    let user = message.from.as_deref().filter(|user| !user.is_bot)?;
    Some((user.id, user.first_name.clone()))
}

/// The message that `message` replies to, as he is told of it.
async fn replied(app: &App, message: &Message) -> Option<Replied> {
    // In a forum topic every message "replies" to the one that opened it.
    let replied = (message.reply_to_message.as_deref())
        .filter(|replied| replied.forum_topic_created.is_none())?;
    let author = if let Some((_, name)) = speaker(replied) {
        Some(name)
    } else {
        let bot = replied.from.as_deref()?;
        if bot.id != app.bot_id {
            Some(format!("{} (бот)", bot.first_name))
        } else if is_his(app, replied).await {
            None
        } else {
            Some(trokhym::GROUP_BOT.to_owned())
        }
    };
    // Whoever quoted a part of it means that part.
    let text = (message.quote.as_deref())
        .filter(|_| !texts::is_about(text_of(replied)))
        .map(|quote| quote.text.clone())
        .or_else(|| shown(replied))
        .unwrap_or_else(|| "[повідомлення без тексту]".to_owned());
    Some(Replied { author, text })
}

/// Whether `message`, which the bot sent, is one of his answers.
async fn is_his(app: &App, message: &Message) -> bool {
    let (chat_id, message_id) = (message.chat.id, message.message_id);
    (app.store.is_answer(chat_id, message_id).await).unwrap_or_else(|error| {
        error!(chat = chat_id, "his answers are not to be told: {error:#}");
        false
    })
}

/// Remembers `text`, which he said as the message `message_id`.
async fn said(app: &App, talk: &Talk, chat_id: i64, message_id: i32, text: &str) {
    talk.memory.said(chat_id, text);
    if let Err(error) = app.store.add_answer(chat_id, message_id).await {
        error!(
            chat = chat_id,
            "an answer will not be known as his: {error:#}"
        );
    }
}

/// What `message` holds, in words: its text, after a mark that names what
/// came with it. `None` for news of the chat itself, which nobody said.
fn shown(message: &Message) -> Option<String> {
    let text = text_of(message);
    // Whoever forwards it, it names the bot's author.
    if texts::is_about(text) {
        return Some(trokhym::ABOUT_THE_BOT.to_owned());
    }
    let mark = if message.photo.is_some() {
        "[фото]"
    } else if message.animation.is_some() {
        "[гіфка]"
    } else if message.video.is_some() {
        "[відео]"
    } else if message.video_note.is_some() {
        "[відеоповідомлення]"
    } else if message.voice.is_some() {
        "[голосове]"
    } else if message.audio.is_some() {
        "[аудіо]"
    } else if let Some(sticker) = message.sticker.as_deref() {
        let emoji = sticker.emoji.as_deref();
        return Some(emoji.map_or_else(
            || "[стікер]".to_owned(),
            |emoji| format!("[стікер {emoji}]"),
        ));
    } else if message.document.is_some() {
        "[файл]"
    } else {
        return (!text.is_empty()).then(|| text.to_owned());
    };
    Some(format!("{mark} {text}").trim_end().to_owned())
}

/// Meets laughter with a grin. A group may not allow reactions: then with nothing.
async fn grin(app: &App, message: &Message) {
    let params = SetMessageReactionParams::builder()
        .chat_id(message.chat.id)
        .message_id(message.message_id)
        .reaction(vec![ReactionType::Emoji(ReactionTypeEmoji {
            emoji: trokhym::GRIN.to_owned(),
        })])
        .build();
    if let Err(error) = app.bot.set_message_reaction(&params).await {
        debug!(chat = message.chat.id, "Трохим could not react: {error}");
    }
}

/// Says that he leaves for a while, in answer to `message`.
async fn leave(app: &App, talk: &Talk, message: &Message, farewell: &str) {
    match reply_plain(&app.bot, message, farewell, Vec::new()).await {
        Ok(sent) => said(app, talk, message.chat.id, sent, farewell).await,
        Err(error) => warn!(chat = message.chat.id, "Трохим could not leave: {error}"),
    }
}

/// How many times he reads the past of a chat for one answer.
const LOOKUPS: usize = 2;

/// Asks the model for his answer to `message`, heard as `heard`, and sends
/// it. `false` when he only said that he could not hear, which costs nothing.
async fn answer(app: &App, talk: &Talk, message: &Message, heard: &mut Heard) -> Result<bool> {
    let chat_id = message.chat.id;
    let taken_in =
        Box::pin(async { tokio::join!(listen(app, talk, message, heard), look(app, message)) });
    let (listened, pictures) =
        with_chat_action(&app.bot, Target::of(message), ChatAction::Typing, taken_in).await;
    if let Err(excuse) = listened {
        let sent = reply_plain(&app.bot, message, excuse, Vec::new()).await?;
        said(app, talk, chat_id, sent, excuse).await;
        return Ok(false);
    }
    let people = people(app, talk, chat_id).await;
    let now = (SystemTime::now().duration_since(UNIX_EPOCH))
        .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX));
    let scene = Scene {
        people: &people,
        transcript: &talk.memory.transcript(chat_id),
        own_words: &talk.memory.own_words(chat_id),
        to: &heard.line,
    };
    let request = with_pictures(pictures, trokhym::request(now, &scene));
    // Only a supergroup has a past that can be read.
    let past = (app.members.as_ref())
        .filter(|_| message.chat.type_field == ChatType::Supergroup)
        .map(|members| Read {
            members,
            chat_id,
            newest: message.message_id,
        });
    let reply = with_chat_action(
        &app.bot,
        Target::of(message),
        ChatAction::Typing,
        spoken(&talk.llm, request, past),
    )
    .await?;

    let answer = match reply {
        Reply::Text(text) => trokhym::outgoing(&text),
        Reply::Declined => Outgoing {
            text: trokhym::DECLINED.to_owned(),
            ..Outgoing::default()
        },
    };
    // Telegram counts in sixteen bits: an answer is far shorter than that.
    let code = (answer.code.iter())
        .filter_map(|code| {
            let entity = MessageEntity::builder()
                .type_field(MessageEntityType::Pre)
                .offset(u16::try_from(code.offset).ok()?)
                .length(u16::try_from(code.length).ok()?)
                .maybe_language(code.language.clone())
                .build();
            Some(entity)
        })
        .collect();
    let sent = reply_plain(&app.bot, message, &answer.text, code).await?;
    said(app, talk, chat_id, sent, &answer.text).await;
    Ok(true)
}

/// How long a voice message he listens to, in seconds.
const LONGEST_SPEECH: u32 = 180;
/// The chat waits while a voice message is fetched.
const SPEECH_TIMEOUT: Duration = Duration::from_secs(15);

/// Puts into `heard` what is said aloud in `message` and in the one it
/// replies to, if he has ears. The error is what he says to a voice message
/// he could not hear: with nothing in it known, there is nothing to answer.
async fn listen(
    app: &App,
    talk: &Talk,
    message: &Message,
    heard: &mut Heard,
) -> Result<(), &'static str> {
    let Some(ears) = &talk.ears else {
        return Ok(());
    };
    let replied = (message.reply_to_message.as_deref()).filter(|_| message.quote.is_none());
    let (here, there) = tokio::join!(speech(app, ears, message), async {
        speech(app, ears, replied?).await
    });
    match (here, there) {
        (Some(Err(excuse)), _) if message.voice.is_some() && text_of(message).is_empty() => {
            return Err(excuse);
        }
        (None | Some(Err(_)), None | Some(Err(_))) => return Ok(()),
        (here, there) => {
            if let Some(Ok(words)) = here {
                heard.shown = format!("{} {words}", heard.shown);
            }
            if let (Some(Ok(words)), Some(replied)) = (there, &mut heard.replied) {
                replied.text = format!("{} {words}", replied.text);
            }
        }
    }
    heard.line = heard.retell(talk, message);
    Ok(())
}

/// What is said in a voice or a round video message, or what he says when it
/// cannot be heard. `None` if `message` is neither.
async fn speech(app: &App, ears: &Ears, message: &Message) -> Option<Result<String, &'static str>> {
    let voice = message.voice.as_deref();
    let video = message.video_note.as_deref();
    let duration = (voice.map(|voice| voice.duration)).or(video.map(|video| video.duration))?;
    if duration > LONGEST_SPEECH {
        return Some(Err(trokhym::TOO_LONG));
    }
    let (sound, file_name) = if let Some(voice) = voice {
        let sound = telegram::fetch(&app.bot, &voice.file_id, SPEECH_TIMEOUT).await;
        (sound.map(|sound| sound.to_vec()), "voice.ogg")
    } else {
        (sound_of(app, &video?.file_id).await, "voice.flac")
    };
    let Some(sound) = sound else {
        warn!(chat = message.chat.id, "speech was not fetched");
        return Some(Err(trokhym::UNHEARD));
    };
    let words = match ears.words(sound, file_name).await {
        Ok(words) => words.trim().to_owned(),
        Err(error) => {
            warn!(
                chat = message.chat.id,
                "a voice message was not heard: {error:#}"
            );
            String::new()
        }
    };
    Some(if words.is_empty() {
        Err(trokhym::UNHEARD)
    } else {
        Ok(words)
    })
}

/// The sound of the video that Telegram keeps under `file_id`. Its picture is
/// left out: whoever recognizes speech has no business seeing who speaks.
async fn sound_of(app: &App, file_id: &str) -> Option<Vec<u8>> {
    let ffmpeg = app.downloader.as_ref()?.ffmpeg()?;
    let video = pictures::save(app, file_id).await.ok()??;
    frames::sound(ffmpeg, video.path()).await
}

/// The pictures of `message` and of the one it replies to, each lot after a
/// line that says whose they are, as the model takes them.
async fn look(app: &App, message: &Message) -> Vec<Value> {
    let replied = async {
        match message.reply_to_message.as_deref() {
            Some(replied) => pictures::of(app, replied).await,
            None => Vec::new(),
        }
    };
    let (replied, here) = tokio::join!(replied, pictures::of(app, message));
    let mut pieces = Vec::new();
    for (label, pictures) in [
        (trokhym::PICTURES_REPLIED, replied),
        (trokhym::PICTURES_HERE, here),
    ] {
        if !pictures.is_empty() {
            pieces.push(json!({"type": "text", "text": label}));
            pieces.extend(pictures.iter().map(pictures::Picture::block));
        }
    }
    pieces
}

/// The request with the `pictures` it is about before it, where the model
/// makes the most of them.
fn with_pictures(mut pictures: Vec<Value>, request: String) -> Value {
    if pictures.is_empty() {
        return Value::from(request);
    }
    pictures.push(json!({"type": "text", "text": request}));
    Value::from(pictures)
}

/// His answer to `request`. With `past`, which gives what was said in the
/// chat from a moment on, the model may read the chat before it answers.
async fn spoken(llm: &Llm, request: Value, past: Option<impl Past>) -> Result<Reply> {
    let Some(past) = past else {
        return llm.reply(trokhym::PERSONA, request).await;
    };
    let tools = trokhym::tools();
    let mut messages = vec![json!({"role": "user", "content": request})];

    for lookup in 0..=LOOKUPS {
        let asking = Some((&tools, lookup < LOOKUPS));
        let conversation = Value::from(messages.clone());
        match llm.turn(trokhym::PERSONA, &conversation, asking).await? {
            Step::Said(reply) => return Ok(reply),
            Step::Asked { turn, calls } => {
                let mut results = Vec::new();
                for call in &calls {
                    results.push(call.result(&read(&past, call).await));
                }
                messages.push(turn);
                messages.push(json!({"role": "user", "content": results}));
            }
        }
    }
    bail!("the model went on asking for the past instead of answering")
}

/// What the tool the model asked for gives it. A failure is told to the
/// model in his words: he answers either way.
async fn read(past: &impl Past, call: &Call) -> String {
    let since = (call.name == trokhym::READ_CHAT)
        .then(|| trokhym::read_from(&call.input))
        .flatten();
    let Some(since) = since else {
        return trokhym::NO_SUCH_DATE.to_owned();
    };
    match past.since(since).await {
        Ok(said) => trokhym::past(&said),
        Err(error) => {
            warn!("the past of a chat cannot be read: {error:#}");
            trokhym::PAST_UNREADABLE.to_owned()
        }
    }
}

/// What tells him the past of a chat.
trait Past {
    /// What was said from the moment `since` on, in seconds of Unix time.
    fn since(&self, since: i64) -> impl Future<Output = Result<Vec<Said>>> + Send;
}

/// The past of a supergroup, read from Telegram.
struct Read<'a> {
    members: &'a Members,
    chat_id: i64,
    /// The id of the latest message of the chat.
    newest: i32,
}

impl Past for Read<'_> {
    async fn since(&self, since: i64) -> Result<Vec<Said>> {
        info!(chat = self.chat_id, since, "Трохим reads the past");
        (self.members)
            .since(self.chat_id, since, self.newest, trokhym::PAST_AT_MOST)
            .await
    }
}

/// Who is in the chat besides him, as the request names them: asked of
/// Telegram once in a while. Empty when that cannot be known, which is no
/// reason for him to stay silent.
async fn people(app: &App, talk: &Talk, chat_id: i64) -> String {
    let now = Instant::now();
    if let Some(known) = talk.memory.people(chat_id, now) {
        return known;
    }
    let Some(members) = &app.members else {
        return String::new();
    };
    let people = match members.present(chat_id).await {
        Ok(mut present) => {
            present.retain(|person| {
                (person.username.as_deref())
                    .is_none_or(|username| !username.eq_ignore_ascii_case(&app.bot_username))
            });
            trokhym::roster(&present)
        }
        Err(error) => {
            warn!(chat = chat_id, "cannot tell who is in the chat: {error:#}");
            String::new()
        }
    };
    // A failure is remembered too: the chat is not asked about on every answer.
    talk.memory.meet(chat_id, people.clone(), now);
    people
}

/// His turn to speak in a chat: over when dropped, however the answer went.
struct Turn<'a> {
    memory: &'a Memory,
    chat_id: i64,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.memory.end(self.chat_id);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use anyhow::Result;
    use frankenstein::types::Message;
    use serde_json::{Value, json};

    use super::{Past, spoken, with_pictures};
    use crate::llm::{Llm, Reply};
    use crate::trokhym::Said;

    use crate::pictures::Picture;
    use crate::testing::{
        ANSWER, DONE, NOTHING, SENT, Server, app, app_that_hears, app_that_talks, body,
        group_message, method, private_message, serve,
    };
    use crate::{texts, trokhym};

    /// A message with `text` sent to the supergroup -100 by the user
    /// `user_id`, whose name is Bob; `rest` adds fields, such as the message
    /// it replies to.
    fn from(user_id: u64, text: &str, rest: &str) -> Message {
        let text = Value::from(text);
        serde_json::from_str(&format!(
            r#"{{"message_id":8,"date":1700000000,
                "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                "from":{{"id":{user_id},"is_bot":false,"first_name":"Bob"}},
                "text":{text}{rest}}}"#
        ))
        .unwrap()
    }

    /// A message of the bot in the group, as Telegram describes it in a reply.
    fn of_the_bot(message_id: i32) -> String {
        format!(
            r#","reply_to_message":{{"message_id":{message_id},"date":1700000000,
                "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                "from":{{"id":1,"is_bot":true,"first_name":"Bot"}},"text":"…"}}"#
        )
    }

    /// A past in which Влад wrote once, at the very moment asked about.
    struct Told;

    impl Past for Told {
        fn since(&self, since: i64) -> impl Future<Output = Result<Vec<Said>>> + Send {
            std::future::ready(Ok(vec![Said {
                at: since,
                author: "Влад".to_owned(),
                text: "їду на море".to_owned(),
            }]))
        }
    }

    /// The model asking to read the chat from a date.
    const ASKS: (u16, &str) = (
        200,
        r#"{"content":[{"type":"tool_use","id":"toolu_1","name":"read_chat",
            "input":{"date":"2023-11-15"}}],"stop_reason":"tool_use"}"#,
    );

    fn llm(server: &Server) -> Llm {
        let model = "claude-haiku-5-5".to_owned();
        Llm::new(
            reqwest::Client::new(),
            server.url.clone(),
            "key".to_owned(),
            model,
        )
    }

    #[tokio::test]
    async fn he_reads_the_past_the_model_asks_for_and_answers_from_it() {
        let server = serve(vec![ASKS, ANSWER]).await;

        let reply = spoken(&llm(&server), "що було".into(), Some(Told))
            .await
            .unwrap();

        assert_eq!(reply, Reply::Text("Шо треба?".to_owned()));
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(body(&requests[0])["tools"][0]["name"], "read_chat");
        let messages = &body(&requests[1])["messages"];
        assert_eq!(messages[0]["content"], "що було");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0]["id"], "toolu_1");
        assert_eq!(
            messages[2],
            json!({"role": "user", "content": [{
                "type": "tool_result",
                "tool_use_id": "toolu_1",
                "content": "2023-11-15 00:00 Влад: їду на море",
            }]})
        );
    }

    #[tokio::test]
    async fn he_reads_the_past_twice_at_most() {
        let server = serve(vec![ASKS, ASKS, ANSWER]).await;

        let reply = spoken(&llm(&server), "що було".into(), Some(Told))
            .await
            .unwrap();

        assert_eq!(reply, Reply::Text("Шо треба?".to_owned()));
        let requests = server.requests();
        assert_eq!(body(&requests[1])["tool_choice"]["type"], "auto");
        assert_eq!(body(&requests[2])["tool_choice"]["type"], "none");
    }

    #[tokio::test]
    async fn without_a_past_to_read_the_model_is_given_no_tools() {
        let server = serve(vec![ANSWER]).await;

        spoken(&llm(&server), "що було".into(), None::<Told>)
            .await
            .unwrap();

        assert!(body(&server.requests()[0]).get("tools").is_none());
    }

    /// What the model was asked in its request number `index`.
    fn asked(llm: &Server, index: usize) -> String {
        let sent = body(&llm.requests()[index]);
        let content = &sent["messages"][0]["content"];
        // With pictures the text comes after them.
        let text = (content.as_array())
            .and_then(|pieces| pieces.last())
            .map_or(content, |last| &last["text"]);
        text.as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn he_answers_when_named() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, ти тут?")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        let sent = body(&requests[0]);
        assert_eq!(sent["text"], "Шо треба?");
        assert_eq!(sent["reply_parameters"]["message_id"], 7);
        assert!(sent.get("parse_mode").is_none(), "{sent}");
        assert_eq!(sent["link_preview_options"]["is_disabled"], true);

        assert_eq!(llm.requests().len(), 1);
        let system = &body(&llm.requests()[0])["system"];
        assert_eq!(system[0]["text"], trokhym::PERSONA);
        assert!(asked(&llm, 0).contains("Ann: Трохиме, ти тут?"));
    }

    #[tokio::test]
    async fn two_who_call_him_at_once_are_both_answered_in_turn() {
        let telegram = serve(vec![SENT, SENT]).await;
        let llm = serve(vec![ANSWER, ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        tokio::join!(
            app.handle(group_message("Трохиме, ти тут?")),
            app.handle(from(6, "Трохим, а я?", "")),
        );

        assert_eq!(telegram.requests().len(), 2);
        let asked = [asked(&llm, 0), asked(&llm, 1)];
        // Each is asked about its own message, whatever was written after it.
        assert!(
            asked[0].contains("<message>\nAnn: Трохиме, ти тут?\n</message>"),
            "{}",
            asked[0]
        );
        assert!(
            asked[1].contains("<message>\nBob: Трохим, а я?\n</message>"),
            "{}",
            asked[1]
        );
        // The second answer is written once the first is said.
        assert!(asked[1].contains("Трохим: Шо треба?"), "{}", asked[1]);
    }

    #[tokio::test]
    async fn code_in_his_answer_is_sent_as_code() {
        const CODE: (u16, &str) = (
            200,
            r#"{"content":[{"type":"text","text":"Ось:\n```c\nint x;\n```"}],
                "stop_reason":"end_turn"}"#,
        );
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![CODE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, напиши код")).await;

        let sent = body(&telegram.requests()[0]);
        assert_eq!(sent["text"], "Ось:\nint x;");
        assert_eq!(
            sent["entities"],
            json!([{"type": "pre", "offset": 5, "length": 6, "language": "c"}])
        );
        assert!(sent.get("parse_mode").is_none(), "{sent}");
    }

    #[tokio::test]
    async fn he_keeps_quiet_when_not_named_but_listens() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("сьогодні їмо піцу")).await;
        assert_eq!(telegram.requests(), NOTHING);
        assert_eq!(llm.requests(), NOTHING);

        app.handle(from(6, "Трохим, шо їмо?", "")).await;
        assert!(asked(&llm, 0).contains("Ann: сьогодні їмо піцу\nBob: Трохим, шо їмо?"));
    }

    #[tokio::test]
    async fn he_answers_a_reply_to_his_own_answer() {
        let telegram = serve(vec![SENT, SENT]).await;
        let llm = serve(vec![ANSWER, ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        // His answer is the message 9: that is what Telegram says it sent.
        app.handle(group_message("Трохиме, ти тут?")).await;

        app.handle(from(6, "а чого так грубо?", &of_the_bot(9)))
            .await;

        assert_eq!(llm.requests().len(), 2);
        let transcript = asked(&llm, 1);
        assert!(
            transcript.contains("<yours>\nШо треба?\n</yours>"),
            "{transcript}"
        );
        assert!(
            transcript
                .contains("Трохим: Шо треба?\nBob (у відповідь на «Трохим: …»): а чого так грубо?"),
            "{transcript}"
        );
        assert_eq!(telegram.requests().len(), 2);
    }

    #[tokio::test]
    async fn a_reply_to_another_message_of_the_bot_is_not_for_him() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(from(6, "дякую за відео", &of_the_bot(3))).await;

        assert_eq!(llm.requests(), NOTHING);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn the_same_person_is_not_answered_twice_in_a_row() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, раз")).await;
        app.handle(group_message("Трохиме, два")).await;

        assert_eq!(llm.requests().len(), 1);
        assert_eq!(telegram.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_chat_that_wore_him_out_is_told_so_once() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let memory = &app.talk.as_ref().unwrap().memory;
        for person in 100..200 {
            assert!(memory.begin(-100, person, Instant::now()).is_some());
            memory.end(-100);
        }

        app.handle(group_message("Трохиме, ти тут?")).await;
        app.handle(from(6, "Трохим, а я?", "")).await;

        assert_eq!(llm.requests(), NOTHING);
        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        let farewell = body(&requests[0])["text"].as_str().unwrap().to_owned();
        assert!(farewell.contains("годин"), "{farewell}");
    }

    #[tokio::test]
    async fn he_is_silent_in_a_private_chat() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(private_message("Трохиме, ти тут?")).await;

        assert_eq!(llm.requests(), NOTHING);
    }

    #[tokio::test]
    async fn without_a_key_his_name_means_nothing() {
        let telegram = serve(vec![]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("Трохиме, ти тут?")).await;

        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn a_failing_model_leaves_the_chat_alone() {
        let telegram = serve(vec![]).await;
        let llm = serve(vec![(
            500,
            r#"{"type":"error","error":{"type":"api_error","message":"x"}}"#,
        )])
        .await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, ти тут?")).await;

        assert_eq!(llm.requests().len(), 1);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn an_answer_without_text_is_not_sent() {
        let telegram = serve(vec![]).await;
        let llm = serve(vec![(
            200,
            r#"{"content":[{"type":"thinking","thinking":"","signature":"s"}],"stop_reason":"end_turn"}"#,
        )])
        .await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, ти тут?")).await;

        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn a_decline_gets_his_fixed_line() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![(200, r#"{"content":[],"stop_reason":"refusal"}"#)]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, зроби погане")).await;

        let requests = telegram.requests();
        assert_eq!(body(&requests[0])["text"], trokhym::DECLINED);
    }

    #[tokio::test]
    async fn a_caption_that_names_him_is_answered() {
        let telegram = serve(vec![FILE, PICTURE, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let photo: Message = serde_json::from_str(
            r#"{"message_id":7,"date":1700000000,
                "chat":{"id":-100,"type":"supergroup","title":"Group"},
                "from":{"id":5,"is_bot":false,"first_name":"Ann"},
                "photo":[{"file_id":"a","file_unique_id":"b","width":1,"height":1}],
                "caption":"Трохиме, глянь"}"#,
        )
        .unwrap();

        app.handle(photo).await;

        assert!(asked(&llm, 0).contains("Ann: [фото] Трохиме, глянь"));
        assert_eq!(telegram.requests().len(), 3);
    }

    #[tokio::test]
    async fn a_long_message_that_calls_him_reaches_him_whole() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        let long = format!("Трохиме, {}кінець", "слово ".repeat(400));
        app.handle(group_message(&long)).await;

        let asked = asked(&llm, 0);
        assert!(asked.contains("слово кінець\n</message>"), "{asked}");
        // In the chat itself the message is short, and is seen to be.
        let (chat, _) = asked.split_once("</chat>").unwrap();
        assert!(chat.ends_with(" […]\n"), "{chat}");
        assert!(!chat.contains("кінець"), "{chat}");
    }

    #[tokio::test]
    async fn he_is_told_what_a_message_replies_to() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        let question = r#","reply_to_message":{"message_id":3,"date":1700000000,
            "chat":{"id":-100,"type":"supergroup","title":"Group"},
            "from":{"id":5,"is_bot":false,"first_name":"Ann"},"text":"що приготувати?"}"#;
        app.handle(from(6, "трохим", question)).await;

        let asked = asked(&llm, 0);
        assert!(
            asked.contains("Bob (у відповідь на «Ann: що приготувати?»): трохим"),
            "{asked}"
        );
    }

    #[tokio::test]
    async fn he_knows_of_a_video_the_bot_sent_that_he_cannot_see_it() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        let video = r#","reply_to_message":{"message_id":3,"date":1700000000,
            "chat":{"id":-100,"type":"supergroup","title":"Group"},
            "from":{"id":1,"is_bot":true,"first_name":"Bot"},
            "video":{"file_id":"a","file_unique_id":"b","width":1,"height":1,"duration":5}}"#;
        app.handle(from(6, "трохим, як тобі?", video)).await;

        let asked = asked(&llm, 0);
        assert!(
            asked.contains("Bob (у відповідь на «бот групи: [відео]»): трохим, як тобі?"),
            "{asked}"
        );
    }

    /// Where Telegram keeps a file, and a picture found there.
    const FILE: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"file_id":"a","file_unique_id":"b","file_path":"files/1"}}"#,
    );
    const PICTURE: (u16, &str) = (200, "GIF89a-picture");
    const SOUND: (u16, &str) = (200, "OggS");
    const SPEECH: (u16, &str) = (200, r#"{"text":"Купіть хліба"}"#);
    const PHOTO: &str = r#""photo":[{"file_id":"a","file_unique_id":"b","width":9,"height":9}]"#;
    const VOICE: &str = r#""voice":{"file_id":"v","file_unique_id":"w","duration":5}"#;

    /// Message `id` of the user 5, Ann, in the supergroup -100, with the
    /// fields `held`.
    fn holding(id: i32, held: &str) -> Message {
        serde_json::from_str(&format!(
            r#"{{"message_id":{id},"date":1700000000,
                "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},{held}}}"#
        ))
        .unwrap()
    }

    /// The field by which a message replies to one of Ann that holds `held`.
    fn to_ann(held: &str) -> String {
        format!(
            r#","reply_to_message":{{"message_id":3,"date":1700000000,
                "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},{held}}}"#
        )
    }

    /// The pieces of what the model was asked first, when there is more than text.
    fn pieces(llm: &Server) -> Vec<Value> {
        let sent = body(&llm.requests()[0]);
        sent["messages"][0]["content"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn he_sees_the_photo_a_message_replies_to() {
        let telegram = serve(vec![FILE, PICTURE, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(from(6, "трохим, як тобі?", &to_ann(PHOTO)))
            .await;

        let pieces = pieces(&llm);
        assert_eq!(pieces.len(), 3, "{pieces:?}");
        assert_eq!(pieces[0]["text"], trokhym::PICTURES_REPLIED);
        assert_eq!(pieces[1]["type"], "image");
        assert_eq!(pieces[1]["source"]["media_type"], "image/gif");
        let request = pieces[2]["text"].as_str().unwrap();
        assert!(
            request.contains("Bob (у відповідь на «Ann: [фото]»): трохим, як тобі?"),
            "{request}"
        );
        assert_eq!(telegram.requests().len(), 3);
    }

    #[tokio::test]
    async fn he_sees_the_photo_he_is_sent_in_reply_even_with_no_words() {
        let telegram = serve(vec![FILE, PICTURE, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        app.store.add_answer(-100, 9).await.unwrap();

        app.handle(holding(8, &format!("{PHOTO}{}", of_the_bot(9))))
            .await;

        assert_eq!(pieces(&llm)[0]["text"], trokhym::PICTURES_HERE);
    }

    #[tokio::test]
    async fn a_sticker_with_no_words_asks_for_no_answer() {
        let telegram = serve(vec![FILE, PICTURE, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        app.store.add_answer(-100, 9).await.unwrap();
        let sticker = r#""sticker":{"file_id":"a","file_unique_id":"b","type":"regular",
            "width":9,"height":9,"is_animated":false,"is_video":false,"emoji":"😂"}"#;

        app.handle(holding(8, &format!("{sticker}{}", of_the_bot(9))))
            .await;

        assert_eq!(telegram.requests(), NOTHING);
        let memory = &app.talk.as_ref().unwrap().memory;
        assert_eq!(
            memory.transcript(-100),
            "Ann (у відповідь на «Трохим: …»): [стікер 😂]"
        );
    }

    #[tokio::test]
    async fn a_photo_that_cannot_be_had_does_not_silence_him() {
        let telegram = serve(vec![
            (400, r#"{"ok":false,"error_code":400,"description":"x"}"#),
            SENT,
        ])
        .await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(from(6, "трохим, як тобі?", &to_ann(PHOTO)))
            .await;

        assert!(asked(&llm, 0).contains("[фото]"));
        assert_eq!(telegram.requests().len(), 2);
    }

    #[tokio::test]
    async fn he_hears_a_voice_message_that_answers_him() {
        let telegram = serve(vec![FILE, (200, "OggS"), SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let stt = serve(vec![(200, r#"{"text":" А ти сам звідки? "}"#)]).await;
        let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;
        app.store.add_answer(-100, 9).await.unwrap();

        app.handle(holding(8, &format!("{VOICE}{}", of_the_bot(9))))
            .await;

        let line = "Ann (у відповідь на «Трохим: …»): [голосове] А ти сам звідки?";
        let asked = asked(&llm, 0);
        assert!(
            asked.contains(&format!("<message>\n{line}\n</message>")),
            "{asked}"
        );
        assert!(
            asked.contains(&format!("<chat>\n{line}\n</chat>")),
            "{asked}"
        );
        assert_eq!(stt.requests().len(), 1);
    }

    #[tokio::test]
    async fn he_hears_the_voice_message_he_is_asked_about() {
        let telegram = serve(vec![FILE, (200, "OggS"), SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let stt = serve(vec![(200, r#"{"text":"Купіть хліба"}"#)]).await;
        let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;

        app.handle(from(6, "Трохим, шо там?", &to_ann(VOICE))).await;

        let asked = asked(&llm, 0);
        assert!(
            asked.contains("Bob (у відповідь на «Ann: [голосове] Купіть хліба»): Трохим, шо там?"),
            "{asked}"
        );
    }

    #[tokio::test]
    async fn a_voice_message_that_is_not_for_him_is_sent_nowhere() {
        let telegram = serve(vec![FILE, SOUND, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let stt = serve(vec![SPEECH]).await;
        let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;

        app.handle(holding(8, VOICE)).await;

        assert_eq!(telegram.requests(), NOTHING);
        assert_eq!(stt.requests(), NOTHING);
        let memory = &app.talk.as_ref().unwrap().memory;
        assert_eq!(memory.transcript(-100), "Ann: [голосове]");
    }

    #[tokio::test]
    async fn a_round_video_is_not_sent_to_be_heard_with_its_picture() {
        let telegram = serve(vec![FILE, (200, "film"), SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let stt = serve(vec![SPEECH]).await;
        // There is no `ffmpeg` to take the sound out with.
        let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;
        app.store.add_answer(-100, 9).await.unwrap();
        let round = r#""video_note":{"file_id":"v","file_unique_id":"w","length":240,
            "duration":5,"file_size":4}"#;

        app.handle(holding(8, &format!("{round}{}", of_the_bot(9))))
            .await;

        assert_eq!(stt.requests(), NOTHING);
        assert!(asked(&llm, 0).contains("[відеоповідомлення]"));
    }

    #[tokio::test]
    async fn a_voice_message_he_could_not_hear_is_not_counted() {
        let telegram = serve(vec![FILE, SOUND, SENT, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let stt = serve(vec![(500, "{}")]).await;
        let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;
        app.store.add_answer(-100, 9).await.unwrap();
        let memory = &app.talk.as_ref().unwrap().memory;
        for person in 100..199 {
            assert!(memory.begin(-100, person, Instant::now()).is_some());
            memory.end(-100);
        }

        app.handle(holding(7, &format!("{VOICE}{}", of_the_bot(9))))
            .await;
        app.handle(from(6, "Трохим, а я?", "")).await;

        let requests = telegram.requests();
        assert_eq!(body(requests.last().unwrap())["text"], "Шо треба?");
    }

    #[tokio::test]
    async fn an_edit_made_while_he_is_busy_is_not_undone() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let memory = &app.talk.as_ref().unwrap().memory;
        // He is writing to somebody else.
        let turn = memory.begin(-100, 99, Instant::now()).unwrap();
        let busy = turn.lock().await;

        tokio::join!(app.handle(from(6, "Трохим, шо їмо?", "")), async {
            while !memory.remembers(-100, 8) {
                tokio::task::yield_now().await;
            }
            app.handle_edit(from(6, "Трохим, шо п'ємо?", "")).await;
            memory.end(-100);
            drop(busy);
        });

        assert_eq!(
            memory.transcript(-100),
            "Bob: Трохим, шо п'ємо?\nТрохим: Шо треба?"
        );
    }

    #[tokio::test]
    async fn an_edit_does_not_take_back_what_he_heard() {
        let telegram = serve(vec![FILE, SOUND, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let stt = serve(vec![SPEECH]).await;
        let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;
        app.store.add_answer(-100, 9).await.unwrap();
        let voice = holding(8, &format!("{VOICE}{}", of_the_bot(9)));

        app.handle(voice.clone()).await;
        app.handle_edit(voice).await;

        let memory = &app.talk.as_ref().unwrap().memory;
        assert!(memory.transcript(-100).contains("[голосове] Купіть хліба"));
    }

    #[tokio::test]
    async fn whoever_he_could_not_hear_is_told_so_for_free() {
        let long = VOICE.replace(r#""duration":5"#, r#""duration":500"#);
        for (voice, files, heard, told) in [
            (
                VOICE,
                vec![FILE, (200, "OggS"), SENT],
                (500, "{}"),
                trokhym::UNHEARD,
            ),
            (
                VOICE,
                vec![FILE, (200, "OggS"), SENT],
                (200, r#"{"text":""}"#),
                trokhym::UNHEARD,
            ),
            (&long, vec![SENT], (200, "{}"), trokhym::TOO_LONG),
        ] {
            let telegram = serve(files).await;
            let llm = serve(vec![]).await;
            let rates = serve(vec![]).await;
            let stt = serve(vec![heard]).await;
            let (app, _dir) = app_that_hears(&telegram, &rates, &llm, &stt).await;
            app.store.add_answer(-100, 9).await.unwrap();

            app.handle(holding(8, &format!("{voice}{}", of_the_bot(9))))
                .await;

            let requests = telegram.requests();
            assert_eq!(body(requests.last().unwrap())["text"], told);
        }
    }

    #[tokio::test]
    async fn without_ears_a_voice_message_gets_no_answer() {
        let telegram = serve(vec![FILE, PICTURE, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        app.store.add_answer(-100, 9).await.unwrap();

        app.handle(holding(8, &format!("{VOICE}{}", of_the_bot(9))))
            .await;

        assert_eq!(telegram.requests(), NOTHING);
    }

    /// Costs two real requests and needs `ffmpeg` on the path:
    /// `cargo test -- --ignored the_real_api_sees --nocapture`.
    #[tokio::test]
    #[ignore = "asks the real API, which needs a key and costs money"]
    async fn the_real_api_sees_pictures_and_videos() {
        dotenvy::dotenv().ok();
        let key = std::env::var("LLM_API_KEY").expect("LLM_API_KEY is not set");
        let model =
            std::env::var("LLM_MODEL").unwrap_or_else(|_| crate::llm::DEFAULT_MODEL.to_owned());
        let llm = Llm::new(
            reqwest::Client::new(),
            crate::llm::ANTHROPIC.to_owned(),
            key.trim().to_owned(),
            model,
        );

        // Six seconds that say one thing and then the opposite.
        let dir = tempfile::tempdir().unwrap();
        let film = dir.path().join("film.mp4");
        let says = |text: &str, when: &str| {
            format!(
                "drawtext=fontfile=assets/fonts/NotoSans-SemiBold.ttf:text='{text}':\
                 fontsize=70:fontcolor=white:x=(w-tw)/2:y=(h-th)/2:enable='{when}'"
            )
        };
        let lines = [
            says("Я НА ДІЄТІ", "lt(t,3)"),
            says("ДЕ МІЙ ТОРТ", "gte(t,3)"),
        ];
        let made = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-f", "lavfi", "-i"])
            .args(["color=c=darkgreen:s=720x1280:d=6", "-vf", &lines.join(",")])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&film)
            .status()
            .unwrap();
        assert!(made.success());
        let frames = crate::frames::frames("ffmpeg".as_ref(), &film, 6).await;
        assert_eq!(frames.len(), 4);
        let frames: Vec<Picture> = (frames.into_iter())
            .map(|bytes| Picture {
                media_type: "image/jpeg",
                bytes,
            })
            .collect();
        let avatar = Picture {
            media_type: "image/png",
            bytes: std::fs::read("assets/avatar.png").unwrap(),
        };

        for (pictures, line) in [
            (
                vec![avatar],
                "Оля (у відповідь на «Макс: [фото]»): трохим, як тобі новий дизайн?",
            ),
            (
                frames,
                "Оля (у відповідь на «бот групи: [відео]»): трохим, про що відос?",
            ),
        ] {
            let mut pieces = vec![json!({"type": "text", "text": trokhym::PICTURES_REPLIED})];
            pieces.extend(pictures.iter().map(Picture::block));
            let scene = trokhym::Scene {
                transcript: line,
                to: line,
                ..trokhym::Scene::default()
            };
            let request = with_pictures(pieces, trokhym::request(1_797_417_000, &scene));
            let reply = llm.reply(trokhym::PERSONA, request).await.unwrap();
            println!("{line}\n  -> {reply:?}\n");
        }
    }

    #[tokio::test]
    async fn he_is_not_told_who_made_the_bot() {
        // What `/about` says, as Telegram gives it back: without the markup.
        let about = Value::from(
            texts::about(true, true)
                .replace("<b>", "")
                .replace("</b>", ""),
        );
        let held = format!(r#""text":{about}"#);
        let of_the_bot =
            to_ann(&held).replace(r#""id":5,"is_bot":false"#, r#""id":1,"is_bot":true"#);
        let quote = r#","quote":{"text":"Автор: @v_hlumak","position":0}"#;

        // Said by the bot, and forwarded by Ann; as a whole, and quoted.
        for replied in [
            of_the_bot.clone(),
            to_ann(&held),
            format!("{of_the_bot}{quote}"),
            format!("{}{quote}", to_ann(&held)),
        ] {
            let telegram = serve(vec![SENT]).await;
            let llm = serve(vec![ANSWER]).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

            app.handle(holding(3, &held)).await;
            app.handle(from(6, "трохим, хто автор?", &replied)).await;

            let asked = asked(&llm, 0).to_lowercase();
            assert!(asked.contains("довідка"), "{asked}");
            for word in ["hlumak", "github"] {
                assert!(!asked.contains(word), "the request carries {word}");
            }
        }
    }

    #[tokio::test]
    async fn an_answer_that_failed_is_not_counted() {
        const BROKEN: (u16, &str) = (500, "{}");
        let telegram = serve(vec![SENT, SENT]).await;
        let llm = serve(vec![BROKEN, ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let memory = &app.talk.as_ref().unwrap().memory;
        for person in 100..199 {
            assert!(memory.begin(-100, person, Instant::now()).is_some());
            memory.end(-100);
        }

        app.handle(group_message("Трохиме, ти тут?")).await;
        app.handle(from(6, "Трохим, а я?", "")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], "Шо треба?");
    }

    #[tokio::test]
    async fn he_leaves_only_after_the_answers_he_owes() {
        let telegram = serve(vec![SENT, SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let memory = &app.talk.as_ref().unwrap().memory;
        for person in 100..199 {
            assert!(memory.begin(-100, person, Instant::now()).is_some());
            memory.end(-100);
        }

        tokio::join!(
            app.handle(group_message("Трохиме, ти тут?")),
            app.handle(from(6, "Трохим, а я?", "")),
        );

        let said: Vec<String> = (telegram.requests().iter())
            .map(|request| body(request)["text"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(said[0], "Шо треба?");
        assert!(said[1].contains("годин"), "{said:?}");
    }

    #[tokio::test]
    async fn a_name_added_by_an_edit_calls_him() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(from(6, "а ти шо скажеш?", "")).await;
        assert_eq!(llm.requests(), NOTHING);
        app.handle_edit(from(6, "Трохим, а ти шо скажеш?", ""))
            .await;

        assert_eq!(telegram.requests().len(), 1);
        let asked = asked(&llm, 0);
        // The chat holds it once, as it reads now.
        assert!(
            asked.contains("<chat>\nBob: Трохим, а ти шо скажеш?\n</chat>"),
            "{asked}"
        );
    }

    #[tokio::test]
    async fn a_correction_of_what_he_answered_is_not_answered_again() {
        let telegram = serve(vec![SENT, SENT]).await;
        let llm = serve(vec![ANSWER, ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(from(6, "Трохим, шо їмо", "")).await;
        // The five seconds between the calls of one person are not what stops him.
        let edited: Message = serde_json::from_str(
            r#"{"message_id":8,"date":1700000000,
                "chat":{"id":-100,"type":"supergroup","title":"Group"},
                "from":{"id":77,"is_bot":false,"first_name":"Bob"},
                "text":"Трохим, шо їмо?"}"#,
        )
        .unwrap();
        app.handle_edit(edited).await;

        assert_eq!(llm.requests().len(), 1);
    }

    #[tokio::test]
    async fn an_edit_of_a_message_he_does_not_remember_calls_nobody() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle_edit(from(6, "Трохим, а я?", "")).await;

        assert_eq!(llm.requests(), NOTHING);
        let memory = &app.talk.as_ref().unwrap().memory;
        assert_eq!(memory.transcript(-100), "");
    }

    #[tokio::test]
    async fn his_answers_are_known_as_his_after_a_restart() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        // All that is left of an answer once the bot has restarted.
        app.store.add_answer(-100, 9).await.unwrap();

        app.handle(from(6, "а чого так грубо?", &of_the_bot(9)))
            .await;

        assert_eq!(telegram.requests().len(), 1);
        assert!(asked(&llm, 0).contains("Bob (у відповідь на «Трохим: …»): а чого так грубо?"));
    }

    #[tokio::test]
    async fn he_knows_that_a_photo_was_there() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let sent = |id: i32, held: &str| -> Message {
            serde_json::from_str(&format!(
                r#"{{"message_id":{id},"date":1700000000,
                    "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                    "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},{held}}}"#
            ))
            .unwrap()
        };

        let photo = r#""photo":[{"file_id":"a","file_unique_id":"b","width":1,"height":1}]"#;
        app.handle(sent(3, photo)).await;
        // News of the chat itself is nothing anybody said.
        app.handle(sent(4, r#""new_chat_title":"Інша назва""#))
            .await;
        app.handle(from(6, "Трохим, ти тут?", "")).await;

        let asked = asked(&llm, 0);
        assert!(
            asked.contains("<chat>\nAnn: [фото]\nBob: Трохим, ти тут?\n</chat>"),
            "{asked}"
        );
    }

    #[tokio::test]
    async fn an_admin_who_writes_as_the_group_is_answered() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        let message: Message = serde_json::from_str(
            r#"{"message_id":7,"date":1700000000,
                "chat":{"id":-100,"type":"supergroup","title":"Group"},
                "sender_chat":{"id":-100,"type":"supergroup","title":"Group"},
                "from":{"id":1087968824,"is_bot":true,"first_name":"Group",
                    "username":"GroupAnonymousBot"},
                "text":"Трохим, ти де?"}"#,
        )
        .unwrap();

        app.handle(message).await;

        assert_eq!(telegram.requests().len(), 1);
        let asked = asked(&llm, 0);
        assert!(asked.contains("анонімний адмін: Трохим, ти де?"), "{asked}");
    }

    #[tokio::test]
    async fn laughter_at_his_answer_gets_a_reaction_and_costs_nothing() {
        let telegram = serve(vec![SENT, DONE]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        app.handle(group_message("Трохиме, ти тут?")).await;

        app.handle(from(6, "АХАХАХАХ", &of_the_bot(9))).await;

        assert_eq!(llm.requests().len(), 1);
        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[1]), "setMessageReaction");
        let sent = body(&requests[1]);
        assert_eq!(sent["message_id"], 8);
        assert_eq!(sent["reaction"], json!([{"type": "emoji", "emoji": "😁"}]));
    }

    #[tokio::test]
    async fn the_model_is_told_nothing_but_who_he_is_and_the_chat() {
        let telegram = serve(vec![SENT]).await;
        let llm = serve(vec![ANSWER]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, ти тут?")).await;

        let request = llm.requests()[0].to_lowercase();
        let (_, sent) = request.split_once("\r\n\r\n").unwrap();
        for word in ["multi_bot", "1:test", "group", "-100"] {
            assert!(!sent.contains(word), "the request carries {word}");
        }
    }
}
