//! Трохим in a group: remembers what is said and answers when he is called.

use std::time::Instant;

use anyhow::Result;
use frankenstein::types::{ChatAction, Message};
use tracing::{error, info};

use crate::app::{App, Talk};
use crate::handlers::download::text_of;
use crate::llm::Reply;
use crate::telegram::{Target, is_group, reply_plain, with_chat_action};
use crate::trokhym::{self, Memory};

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
    talk.memory.hear(chat_id, &user.first_name, text);

    let answers_him = (message.reply_to_message.as_deref())
        .is_some_and(|replied| talk.memory.is_his(chat_id, replied.message_id));
    if !answers_him && !trokhym::names_him(text, &app.bot_username) {
        return;
    }
    if !talk.memory.begin(chat_id, user.id, Instant::now()) {
        return;
    }
    let _turn = Turn {
        memory: &talk.memory,
        chat_id,
    };

    match answer(app, talk, message).await {
        Ok(()) => info!(chat = chat_id, user = user.id, "Трохим answered"),
        Err(error) => error!(chat = chat_id, "Трохим could not answer: {error:#}"),
    }
}

/// Asks the model for his answer to `message` and sends it.
async fn answer(app: &App, talk: &Talk, message: &Message) -> Result<()> {
    let chat_id = message.chat.id;
    let request = trokhym::request(&talk.memory.transcript(chat_id));
    let reply = with_chat_action(
        &app.bot,
        Target::of(message),
        ChatAction::Typing,
        talk.llm.reply(trokhym::PERSONA, &request),
    )
    .await?;

    let text = match reply {
        Reply::Text(text) => trokhym::outgoing(&text),
        Reply::Declined => trokhym::DECLINED.to_owned(),
    };
    let sent = reply_plain(&app.bot, message, &text).await?;
    talk.memory.said(chat_id, sent, &text);
    Ok(())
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
    use frankenstein::types::Message;
    use serde_json::Value;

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
