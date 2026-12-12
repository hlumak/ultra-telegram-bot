//! Who may use the bot: the gate every message passes, and the request the
//! owner gets about a chat that is seen for the first time.

use anyhow::Result;
use frankenstein::methods::SendMessageParams;
use frankenstein::types::{
    ButtonStyle, InlineKeyboardButton, InlineKeyboardMarkup, Message, ReplyMarkup, User,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::{info, warn};

use crate::app::App;
use crate::mentions::escape_html;
use crate::store::{Access, Status};
use crate::telegram::{is_group, is_private, reply_text};
use crate::texts;

/// Whether `message` may be handled. A chat seen for the first time is put
/// on the list as waiting, and the owner is asked about it: once, however
/// much the chat writes before the owner decides.
pub async fn admit(app: &App, message: &Message) -> Result<bool> {
    let Some(admin_id) = app.admin_id else {
        return Ok(true);
    };
    let chat_id = message.chat.id;
    let private = is_private(message);
    if private && i64::try_from(admin_id) == Ok(chat_id) {
        return Ok(true);
    }
    if !private && !is_group(message) {
        return Ok(false);
    }

    if (message.left_chat_member.as_ref()).is_some_and(|user| user.id == app.bot_id) {
        // Out of the group, off the list: whoever adds the bot again asks again.
        app.store.forget_access(chat_id).await?;
        return Ok(false);
    }
    // A group that becomes a supergroup gets a new id and says so twice: in
    // the old chat and in the new one, in either order.
    if let Some(new_id) = message.migrate_to_chat_id {
        app.store.move_access(chat_id, new_id).await?;
        return Ok(false);
    }
    if let Some(old_id) = message.migrate_from_chat_id {
        app.store.move_access(old_id, chat_id).await?;
        return Ok(false);
    }

    let title = title_of(message);
    match app.store.access(chat_id).await? {
        Some(access) if access.status == Status::Allowed => {
            if access.title != title {
                app.store.rename_access(chat_id, &title).await?;
            }
            Ok(true)
        }
        Some(_) => Ok(false),
        None => {
            // Only the message that put the chat on the list asks the owner:
            // of two that arrive together, one finds the chat already there.
            if app.store.request_access(chat_id, &title).await? {
                ask_owner(app, admin_id, message, &title).await;
                if private {
                    reply_text(&app.bot, message, texts::ACCESS_BY_APPROVAL).await?;
                }
            }
            Ok(false)
        }
    }
}

/// The buttons the owner decides with. `origin` says where they are shown:
/// `ask` under a request, `panel` in the panel.
pub fn decision_buttons(origin: &str, access: &Access) -> Vec<InlineKeyboardButton> {
    let chat_id = access.chat_id;
    let deny = if access.is_group() {
        texts::DENY_AND_LEAVE_BUTTON
    } else {
        texts::DENY_BUTTON
    };
    vec![
        InlineKeyboardButton::builder()
            .text(texts::ALLOW_BUTTON)
            .callback_data(format!("{origin}:allow:{chat_id}"))
            .style(ButtonStyle::Success)
            .build(),
        InlineKeyboardButton::builder()
            .text(deny)
            .callback_data(format!("{origin}:deny:{chat_id}"))
            .style(ButtonStyle::Danger)
            .build(),
    ]
}

/// Sends the owner the request about the chat `message` came from. An owner
/// who cannot be reached still finds the request in the panel.
async fn ask_owner(app: &App, admin_id: u64, message: &Message, title: &str) {
    let access = Access {
        chat_id: message.chat.id,
        title: title.to_owned(),
        status: Status::Pending,
    };
    let mut text = if access.is_group() {
        texts::GROUP_ASKS.replace("{title}", &escape_html(title))
    } else {
        texts::PERSON_ASKS.replace("{who}", &escape_html(title))
    };
    let bot_was_added = (message.new_chat_members.as_ref())
        .is_some_and(|members| members.iter().any(|user| user.id == app.bot_id));
    if let (true, Some(adder)) = (bot_was_added, message.from.as_deref()) {
        text.push('\n');
        text.push_str(&texts::ADDED_BY.replace("{who}", &escape_html(&name_of(adder))));
    }

    let keyboard = InlineKeyboardMarkup::builder()
        .inline_keyboard(vec![decision_buttons("ask", &access)])
        .build();
    let params = SendMessageParams::builder()
        .chat_id(i64::try_from(admin_id).unwrap_or_default())
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(keyboard))
        .build();
    match app.bot.send_message(&params).await {
        Ok(_) => info!(chat = access.chat_id, "asked the owner about a new chat"),
        Err(error) => warn!(
            chat = access.chat_id,
            "could not ask the owner about a new chat: {error}"
        ),
    }
}

/// What the chat is called on the list: the name of the group, or of the person.
fn title_of(message: &Message) -> String {
    if is_private(message) {
        match message.from.as_deref() {
            Some(user) => name_of(user),
            None => message.chat.first_name.clone().unwrap_or_default(),
        }
    } else {
        message.chat.title.clone().unwrap_or_default()
    }
}

/// The full name of the user, with the username when there is one.
fn name_of(user: &User) -> String {
    let mut name = user.first_name.clone();
    if let Some(last_name) = &user.last_name {
        name.push(' ');
        name.push_str(last_name);
    }
    if let Some(username) = &user.username {
        name.push_str(" (@");
        name.push_str(username);
        name.push(')');
    }
    name
}

#[cfg(test)]
mod tests {
    use frankenstein::types::Message;

    use crate::store::Status;
    use crate::testing::{
        ADMIN, NOTHING, SENT, app, app_with_admin, body, group_message, method, private_message,
        private_message_from, serve,
    };
    use crate::texts;

    const FORBIDDEN: (u16, &str) = (
        403,
        r#"{"ok":false,"error_code":403,"description":"Forbidden: bot was blocked by the user"}"#,
    );

    /// Something that happened in the group `chat`, by the hand of user 5:
    /// `event` is the fields Telegram adds to the message.
    fn group_event(chat: &str, event: &str) -> Message {
        serde_json::from_str(&format!(
            r#"{{"message_id":7,"date":1700000000,"chat":{chat},
                "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},{event}}}"#
        ))
        .unwrap()
    }

    const GROUP: &str = r#"{"id":-100,"type":"supergroup","title":"Group"}"#;
    const THE_BOT: &str = r#"{"id":1,"is_bot":true,"first_name":"Bot"}"#;

    async fn allow(app: &crate::app::App, chat_id: i64, title: &str) {
        app.store.request_access(chat_id, title).await.unwrap();
        app.store
            .set_access(chat_id, Status::Allowed)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn without_an_owner_everyone_is_served() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("/about")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], texts::ABOUT);
        assert_eq!(app.store.access_list().await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn an_unknown_group_is_not_answered_and_the_owner_is_asked_once() {
        let telegram = serve(vec![SENT, SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle(group_message("/about")).await;
        app.handle(group_message("/about")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        let sent = body(&requests[0]);
        assert_eq!(sent["chat_id"], ADMIN);
        assert_eq!(sent["text"], "🆕 Група «Group» хоче користуватися ботом.");
        assert_eq!(sent["parse_mode"], "HTML");
        let buttons = &sent["reply_markup"]["inline_keyboard"][0];
        assert_eq!(buttons[0]["text"], texts::ALLOW_BUTTON);
        assert_eq!(buttons[0]["callback_data"], "ask:allow:-100");
        assert_eq!(buttons[1]["text"], texts::DENY_AND_LEAVE_BUTTON);
        assert_eq!(buttons[1]["callback_data"], "ask:deny:-100");
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(
            (access.title.as_str(), access.status),
            ("Group", Status::Pending)
        );
    }

    #[tokio::test]
    async fn a_stranger_is_told_to_wait_once() {
        let telegram = serve(vec![SENT, SENT, SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle(private_message("привіт")).await;
        app.handle(private_message("ну привіт же")).await;

        let sent: Vec<_> = telegram.requests().iter().map(|r| body(r)).collect();
        assert_eq!(sent.len(), 2);
        let to_owner = sent.iter().find(|sent| sent["chat_id"] == ADMIN).unwrap();
        assert_eq!(to_owner["text"], "🆕 Ann хоче користуватися ботом.");
        let buttons = &to_owner["reply_markup"]["inline_keyboard"][0];
        assert_eq!(buttons[0]["callback_data"], "ask:allow:5");
        assert_eq!(buttons[1]["text"], texts::DENY_BUTTON);
        assert_eq!(buttons[1]["callback_data"], "ask:deny:5");
        let to_stranger = sent.iter().find(|sent| sent["chat_id"] == 5).unwrap();
        assert_eq!(to_stranger["text"], texts::ACCESS_BY_APPROVAL);
    }

    #[tokio::test]
    async fn an_allowed_group_is_served() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;

        app.handle(group_message("/about")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(body(&requests[0])["text"], texts::ABOUT);
    }

    #[tokio::test]
    async fn an_allowed_person_is_served() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, 5, "Ann").await;

        app.handle(private_message("/about")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], texts::ABOUT);
    }

    #[tokio::test]
    async fn a_denied_person_hears_nothing() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(5, "Ann").await.unwrap();
        app.store.set_access(5, Status::Denied).await.unwrap();

        app.handle(private_message("привіт")).await;

        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn the_owner_is_always_served() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle(private_message_from(ADMIN, "/about")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], texts::ABOUT);
        assert_eq!(app.store.access_list().await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn the_owner_does_not_open_a_group_by_writing_in_it() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        let message = serde_json::from_str(&format!(
            r#"{{"message_id":7,"date":1700000000,"chat":{GROUP},
                "from":{{"id":{ADMIN},"is_bot":false,"first_name":"Owner"}},"text":"/about"}}"#
        ))
        .unwrap();

        app.handle(message).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["chat_id"], ADMIN);
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Pending);
    }

    #[tokio::test]
    async fn the_request_names_who_added_the_bot() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        let added = group_event(GROUP, &format!(r#""new_chat_members":[{THE_BOT}]"#));

        app.handle(added).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            body(&requests[0])["text"],
            "🆕 Група «Group» хоче користуватися ботом.\nДодав: Ann"
        );
    }

    #[tokio::test]
    async fn a_name_with_markup_is_escaped() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        let chat = r#"{"id":-100,"type":"supergroup","title":"<b>x</b> & co"}"#;

        app.handle(group_event(chat, r#""text":"hi""#)).await;

        let requests = telegram.requests();
        assert_eq!(
            body(&requests[0])["text"],
            "🆕 Група «&lt;b&gt;x&lt;/b&gt; &amp; co» хоче користуватися ботом."
        );
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.title, "<b>x</b> & co");
    }

    #[tokio::test]
    async fn a_person_is_named_in_full() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        let message = serde_json::from_str(
            r#"{"message_id":7,"date":1700000000,
                "chat":{"id":5,"type":"private","first_name":"Ann"},
                "from":{"id":5,"is_bot":false,"first_name":"Ann","last_name":"Lee",
                        "username":"ann"},"text":"hi"}"#,
        )
        .unwrap();

        app.handle(message).await;

        let sent: Vec<_> = telegram.requests().iter().map(|r| body(r)).collect();
        let to_owner = sent.iter().find(|sent| sent["chat_id"] == ADMIN).unwrap();
        assert_eq!(
            to_owner["text"],
            "🆕 Ann Lee (@ann) хоче користуватися ботом."
        );
        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(access.title, "Ann Lee (@ann)");
    }

    #[tokio::test]
    async fn an_owner_who_cannot_be_reached_leaves_the_request_pending() {
        let telegram = serve(vec![FORBIDDEN, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle(group_message("hi")).await;

        assert_eq!(telegram.requests().len(), 1);
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Pending);
    }

    #[tokio::test]
    async fn an_allowed_group_that_changes_its_name_is_renamed() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "").await;

        app.handle(group_message("hi")).await;

        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(
            (access.title.as_str(), access.status),
            ("Group", Status::Allowed)
        );
    }

    #[tokio::test]
    async fn a_group_the_bot_was_removed_from_is_forgotten() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;

        app.handle(group_event(
            GROUP,
            &format!(r#""left_chat_member":{THE_BOT}"#),
        ))
        .await;

        assert_eq!(app.store.access(-100).await.unwrap(), None);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn an_unknown_group_the_bot_leaves_is_not_asked_about() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle(group_event(
            GROUP,
            &format!(r#""left_chat_member":{THE_BOT}"#),
        ))
        .await;

        assert_eq!(app.store.access(-100).await.unwrap(), None);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn a_group_that_becomes_a_supergroup_stays_allowed() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;
        let old = r#"{"id":-100,"type":"group","title":"Group"}"#;

        app.handle(group_event(old, r#""migrate_to_chat_id":-1001"#))
            .await;

        assert_eq!(app.store.access(-100).await.unwrap(), None);
        let moved = app.store.access(-1001).await.unwrap().unwrap();
        assert_eq!(moved.status, Status::Allowed);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn the_supergroup_may_announce_itself_before_the_group_says_goodbye() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;
        let new = r#"{"id":-1001,"type":"supergroup","title":"Group"}"#;

        app.handle(group_event(new, r#""migrate_from_chat_id":-100"#))
            .await;

        let moved = app.store.access(-1001).await.unwrap().unwrap();
        assert_eq!(moved.status, Status::Allowed);
        assert_eq!(telegram.requests(), NOTHING);
    }
}
