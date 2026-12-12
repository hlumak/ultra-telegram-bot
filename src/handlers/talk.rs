//! Трохим in a group: remembers what is said and answers when he is called.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, bail};
use frankenstein::types::{ChatAction, ChatType, Message, MessageEntity, MessageEntityType};
use serde_json::{Value, json};
use tracing::{error, info, warn};

use crate::app::{App, Talk};
use crate::handlers::download::text_of;
use crate::llm::{Call, Llm, Reply, Step};
use crate::members::Members;
use crate::telegram::{Target, is_group, reply_plain, with_chat_action};
use crate::trokhym::{self, Memory, Outgoing, Said};

/// Remembers a plain message of a group and, when it calls Трохим, answers
/// it. A failure is logged and the chat hears nothing: he is not worth an
/// error message.
pub async fn hear(app: &App, message: &Message) {
    let Some(talk) = &app.talk else {
        return;
    };
    let Some(user) = message.from.as_deref() else {
        return;
    };
    let text = text_of(message);
    if !is_group(message) || user.is_bot || text.is_empty() {
        return;
    }

    let chat_id = message.chat.id;
    let line = talk.memory.hear(chat_id, &user.first_name, text);

    let answers_him = (message.reply_to_message.as_deref())
        .is_some_and(|replied| talk.memory.is_his(chat_id, replied.message_id));
    if !answers_him && !trokhym::names_him(text, &app.bot_username) {
        return;
    }
    let Some(turn) = talk.memory.begin(chat_id, user.id, Instant::now()) else {
        return;
    };
    let _turn = Turn {
        memory: &talk.memory,
        chat_id,
    };
    // Whoever called him while he was answering waits here for their turn.
    let _speaking = turn.lock().await;

    match answer(app, talk, message, &line).await {
        Ok(()) => info!(chat = chat_id, user = user.id, "Трохим answered"),
        Err(error) => error!(chat = chat_id, "Трохим could not answer: {error:#}"),
    }
}

/// How many times he reads the past of a chat for one answer.
const LOOKUPS: usize = 2;

/// Asks the model for his answer to `message`, remembered as `line`, and sends it.
async fn answer(app: &App, talk: &Talk, message: &Message, line: &str) -> Result<()> {
    let chat_id = message.chat.id;
    let people = people(app, talk, chat_id).await;
    let now = (SystemTime::now().duration_since(UNIX_EPOCH))
        .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX));
    let request = trokhym::request(now, &people, &talk.memory.transcript(chat_id), line);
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
        spoken(&talk.llm, &request, past),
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
    talk.memory.said(chat_id, sent, &answer.text);
    Ok(())
}

/// His answer to `request`. With `past`, which gives what was said in the
/// chat from a moment on, the model may read the chat before it answers.
async fn spoken(llm: &Llm, request: &str, past: Option<impl Past>) -> Result<Reply> {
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
    use anyhow::Result;
    use frankenstein::types::Message;
    use serde_json::{Value, json};

    use super::{Past, spoken};
    use crate::llm::{Llm, Reply};
    use crate::trokhym::Said;

    use crate::testing::{
        ANSWER, NOTHING, SENT, Server, app, app_that_talks, body, group_message, method,
        private_message, serve,
    };
    use crate::trokhym;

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

        let reply = spoken(&llm(&server), "що було", Some(Told)).await.unwrap();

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

        let reply = spoken(&llm(&server), "що було", Some(Told)).await.unwrap();

        assert_eq!(reply, Reply::Text("Шо треба?".to_owned()));
        let requests = server.requests();
        assert_eq!(body(&requests[1])["tool_choice"]["type"], "auto");
        assert_eq!(body(&requests[2])["tool_choice"]["type"], "none");
    }

    #[tokio::test]
    async fn without_a_past_to_read_the_model_is_given_no_tools() {
        let server = serve(vec![ANSWER]).await;

        spoken(&llm(&server), "що було", None::<Told>)
            .await
            .unwrap();

        assert!(body(&server.requests()[0]).get("tools").is_none());
    }

    /// What the model was asked in its request number `index`.
    fn asked(llm: &Server, index: usize) -> String {
        let sent = body(&llm.requests()[index]);
        sent["messages"][0]["content"].as_str().unwrap().to_owned()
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
        assert_eq!(body(&llm.requests()[0])["system"], trokhym::PERSONA);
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
            asked[0].contains("на повідомлення «Ann: Трохиме, ти тут?»"),
            "{}",
            asked[0]
        );
        assert!(
            asked[1].contains("на повідомлення «Bob: Трохим, а я?»"),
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
            transcript.contains("Трохим: Шо треба?\nBob: а чого так грубо?"),
            "{transcript}"
        );
        assert_eq!(telegram.requests().len(), 2);
    }

    #[tokio::test]
    async fn a_reply_to_another_message_of_the_bot_is_not_for_him() {
        let telegram = serve(vec![]).await;
        let llm = serve(vec![]).await;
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
        let telegram = serve(vec![SENT]).await;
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

        assert!(asked(&llm, 0).contains("Ann: Трохиме, глянь"));
        assert_eq!(telegram.requests().len(), 1);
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
