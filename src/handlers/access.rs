//! Who may use the bot: the gate every message passes, the request the
//! owner gets about a chat that is seen for the first time, and what the
//! owner's answer does.

use anyhow::Result;
use frankenstein::methods::{
    AnswerCallbackQueryParams, EditMessageTextParams, LeaveChatParams, SendMessageParams,
};
use frankenstein::types::{
    ButtonStyle, CallbackQuery, ChatMember, ChatMemberUpdated, ChatType, InlineKeyboardButton,
    InlineKeyboardMarkup, MaybeInaccessibleMessage, Message, ReplyMarkup, User,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::{info, warn};

use crate::app::App;
use crate::handlers::talk;
use crate::mentions::escape_html;
use crate::store::{Access, Status};
use crate::telegram::{Target, is_group, is_private, reply_text, send_text};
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
    // Someone who ran `/set_tag_msg` in an allowed group was asked to send
    // the new message here: that is the group using the bot, not a stranger.
    let owes_tag_message =
        (message.from.as_ref()).is_some_and(|user| app.pending_tag_setups().contains_key(&user.id));
    if private && owes_tag_message {
        return Ok(true);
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

/// The bot's own membership in a chat changed. A group that removed the bot
/// loses its place on the list, so whoever adds the bot again asks again.
/// Telegram always tells this, unlike the message about a member leaving.
pub async fn membership(app: &App, update: &ChatMemberUpdated) -> Result<()> {
    let group = matches!(
        update.chat.type_field,
        ChatType::Group | ChatType::Supergroup
    );
    let gone = matches!(
        update.new_chat_member,
        ChatMember::Left(_) | ChatMember::Kicked(_)
    );
    if group && gone {
        talk::forget(app, update.chat.id).await;
    }
    if app.admin_id.is_some() && group && gone && app.store.forget_access(update.chat.id).await? {
        info!(chat = update.chat.id, "removed from a group: forgot it");
    }
    Ok(())
}

/// The buttons under a request, which the owner decides with.
pub fn decision_buttons(access: &Access) -> Vec<InlineKeyboardButton> {
    let chat_id = access.chat_id;
    let deny = if access.is_group() {
        texts::DENY_AND_LEAVE_BUTTON
    } else {
        texts::DENY_BUTTON
    };
    vec![
        InlineKeyboardButton::builder()
            .text(texts::ALLOW_BUTTON)
            .callback_data(format!("ask:allow:{chat_id}"))
            .style(ButtonStyle::Success)
            .build(),
        InlineKeyboardButton::builder()
            .text(deny)
            .callback_data(format!("ask:deny:{chat_id}"))
            .style(ButtonStyle::Danger)
            .build(),
    ]
}

/// What the owner does with a chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Allow,
    Deny,
    /// Take a chat off the list, whatever it was there as.
    Remove,
}

/// A press of a button under a request, as its data spells it:
/// `ask:<allow|deny>:<chat id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    pub action: Action,
    pub chat_id: i64,
}

impl Press {
    pub fn parse(data: &str) -> Option<Self> {
        let mut parts = data.split(':');
        if parts.next()? != "ask" {
            return None;
        }
        let action = match parts.next()? {
            "allow" => Action::Allow,
            "deny" => Action::Deny,
            _ => return None,
        };
        let chat_id = parts.next()?.parse().ok()?;
        parts.next().is_none().then_some(Self { action, chat_id })
    }
}

/// Whether the user is the owner of the bot. Nobody is when it has none.
pub fn is_owner(app: &App, user_id: u64) -> bool {
    app.admin_id == Some(user_id)
}

/// Whether a button under the bot's message in `chat_id` still works for the
/// user: it does not in a chat that lost its access.
pub async fn serves(app: &App, chat_id: i64, user_id: u64) -> Result<bool> {
    Ok(is_owner(app, user_id) || serves_chat(app, chat_id).await?)
}

/// Whether the bot works in the chat: the owner allowed it, or there is no owner to ask.
pub async fn serves_chat(app: &App, chat_id: i64) -> Result<bool> {
    if app.admin_id.is_none() {
        return Ok(true);
    }
    let access = app.store.access(chat_id).await?;
    Ok(access.is_some_and(|access| access.status == Status::Allowed))
}

/// Carries out what the owner pressed. Returns the chat as it stood before
/// the press, or `None` when the press changed nothing: it was not the
/// owner's, the chat is no longer on the list, or it no longer waits for
/// the decision the press gives.
pub async fn decide(
    app: &App,
    query: &CallbackQuery,
    action: Action,
    chat_id: i64,
) -> Result<Option<Access>> {
    if !is_owner(app, query.from.id) {
        return Ok(None);
    }
    let Some(access) = app.store.access(chat_id).await? else {
        return Ok(None);
    };
    // Denying answers a request. A button of a request that was since
    // answered otherwise must not undo that: least of all make the bot
    // leave a group it was allowed into.
    if action == Action::Deny && access.status != Status::Pending {
        return Ok(None);
    }

    match (action, access.is_group()) {
        (Action::Allow, group) => {
            app.store.set_access(chat_id, Status::Allowed).await?;
            // A person was told to wait for this; a group was told nothing.
            if !group && access.status != Status::Allowed {
                let told = send_text(&app.bot, Target::chat(chat_id), texts::ACCESS_GRANTED);
                if let Err(error) = told.await {
                    info!(chat = chat_id, "could not tell about the access: {error}");
                }
            }
        }
        (Action::Deny | Action::Remove, true) => {
            let params = LeaveChatParams::builder().chat_id(chat_id).build();
            // The bot may be out of the group already.
            if let Err(error) = app.bot.leave_chat(&params).await {
                info!(chat = chat_id, "could not leave the group: {error}");
            }
            talk::forget(app, chat_id).await;
            app.store.forget_access(chat_id).await?;
        }
        (Action::Deny, false) => {
            app.store.set_access(chat_id, Status::Denied).await?;
        }
        // Forgotten, not denied: the person may ask again.
        (Action::Remove, false) => {
            app.store.forget_access(chat_id).await?;
        }
    }
    info!(chat = chat_id, ?action, "the owner decided");
    Ok(Some(access))
}

/// A press under a request: carries it out and turns the request into its outcome.
pub async fn answer_request(app: &App, query: &CallbackQuery, press: Press) -> Result<()> {
    let Some(access) = decide(app, query, press.action, press.chat_id).await? else {
        let stale = is_owner(app, query.from.id).then_some(texts::STALE_REQUEST);
        return acknowledge(app, query, stale).await;
    };

    if let Some((chat_id, message_id)) = message_of(query) {
        let verdict = match press.action {
            Action::Allow => texts::ALLOWED_VERDICT,
            Action::Deny | Action::Remove => texts::DENIED_VERDICT,
        };
        let params = EditMessageTextParams::builder()
            .chat_id(chat_id)
            .message_id(message_id)
            .text(verdict.replace("{title}", &escape_html(&label(&access))))
            .parse_mode(ParseMode::Html)
            .build();
        if let Err(error) = app.bot.edit_message_text(&params).await {
            warn!("could not rewrite a request: {error}");
        }
    }
    acknowledge(app, query, None).await
}

/// Tells Telegram the press was dealt with, or its button keeps spinning;
/// `text` is shown to the one who pressed.
pub async fn acknowledge(app: &App, query: &CallbackQuery, text: Option<&str>) -> Result<()> {
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(&query.id)
        .maybe_text(text)
        .build();
    app.bot.answer_callback_query(&params).await?;
    Ok(())
}

/// The chat and the id of the message the pressed button is under.
pub fn message_of(query: &CallbackQuery) -> Option<(i64, i32)> {
    match query.message.as_ref()? {
        MaybeInaccessibleMessage::Message(message) => Some((message.chat.id, message.message_id)),
        MaybeInaccessibleMessage::InaccessibleMessage(message) => {
            Some((message.chat.id, message.message_id))
        }
    }
}

/// What to call the chat: by its name, or by its id while the name is not known.
pub fn label(access: &Access) -> String {
    if access.title.is_empty() {
        access.chat_id.to_string()
    } else {
        access.title.clone()
    }
}

/// Sends the owner the request about the chat `message` came from. An owner
/// who cannot be reached still finds the request in the panel.
async fn ask_owner(app: &App, admin_id: u64, message: &Message, title: &str) {
    let access = Access {
        chat_id: message.chat.id,
        title: title.to_owned(),
        status: Status::Pending,
        since: 0,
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
        .inline_keyboard(vec![decision_buttons(&access)])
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
    use frankenstein::types::{CallbackQuery, ChatMemberUpdated, Message};

    use super::{Action, Press};
    use crate::app::App;
    use crate::store::Status;
    use crate::testing::{
        ADMIN, DONE, NOTHING, SENT, app, app_with_admin, body, group_message, method,
        private_message, private_message_from, serve,
    };
    use crate::texts;
    use crate::trokhym::Said;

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

    const BAD_REQUEST: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
    );

    /// A press by `from` of a button with `data` under the bot's message 9 in
    /// the owner's private chat.
    fn press(from: u64, data: &str) -> CallbackQuery {
        press_in(&format!(r#"{{"id":{ADMIN},"type":"private"}}"#), from, data)
    }

    fn press_in(chat: &str, from: u64, data: &str) -> CallbackQuery {
        serde_json::from_str(&format!(
            r#"{{"id":"press-1","from":{{"id":{from},"is_bot":false,"first_name":"Ann"}},
                "chat_instance":"1","data":"{data}",
                "message":{{"message_id":9,"date":1700000000,"chat":{chat}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn a_press_is_read_from_its_data() {
        assert_eq!(
            Press::parse("ask:allow:-100"),
            Some(Press {
                action: Action::Allow,
                chat_id: -100
            })
        );
        assert_eq!(
            Press::parse("ask:deny:5"),
            Some(Press {
                action: Action::Deny,
                chat_id: 5
            })
        );
        for data in [
            "panel:remove:5",
            "ask:remove:5",
            "adm:allow:5:p:0",
            "remove",
            "ask:allow",
            "ask:allow:x",
            "ask:allow:5:6",
            "ask:burn:5",
            "else:allow:5",
            "",
        ] {
            assert_eq!(Press::parse(data), None, "{data}");
        }
    }

    #[tokio::test]
    async fn allowing_a_group_opens_it_and_rewrites_the_request() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(-100, "Group <1>").await.unwrap();

        app.handle_callback(press(ADMIN, "ask:allow:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        let edited = body(&requests[0]);
        assert_eq!(edited["chat_id"], ADMIN);
        assert_eq!(edited["message_id"], 9);
        assert_eq!(edited["text"], "✅ Дозволено: Group &lt;1&gt;");
        assert_eq!(edited["parse_mode"], "HTML");
        assert!(edited["reply_markup"].is_null(), "the buttons are gone");
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert_eq!(body(&requests[1])["callback_query_id"], "press-1");
        assert!(body(&requests[1])["text"].is_null());
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed);
    }

    #[tokio::test]
    async fn allowing_a_person_tells_them() {
        let telegram = serve(vec![SENT, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(5, "Ann").await.unwrap();

        app.handle_callback(press(ADMIN, "ask:allow:5")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "sendMessage");
        assert_eq!(body(&requests[0])["chat_id"], 5);
        assert_eq!(body(&requests[0])["text"], texts::ACCESS_GRANTED);
        assert_eq!(body(&requests[1])["text"], "✅ Дозволено: Ann");
        assert_eq!(method(&requests[2]), "answerCallbackQuery");
        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed);
    }

    #[tokio::test]
    async fn a_person_who_blocked_the_bot_is_still_allowed() {
        let telegram = serve(vec![FORBIDDEN, SENT, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(5, "Ann").await.unwrap();

        app.handle_callback(press(ADMIN, "ask:allow:5")).await;

        assert_eq!(telegram.requests().len(), 3);
        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed);
    }

    #[tokio::test]
    async fn denying_a_group_leaves_it_and_forgets_it() {
        let telegram = serve(vec![DONE, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(-100, "Group").await.unwrap();

        app.handle_callback(press(ADMIN, "ask:deny:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "leaveChat");
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(method(&requests[1]), "editMessageText");
        assert_eq!(body(&requests[1])["text"], "🚫 Відхилено: Group");
        assert_eq!(method(&requests[2]), "answerCallbackQuery");
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn denying_a_person_is_remembered() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(5, "Ann").await.unwrap();

        app.handle_callback(press(ADMIN, "ask:deny:5")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(body(&requests[0])["text"], "🚫 Відхилено: Ann");
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Denied);
    }

    #[tokio::test]
    async fn only_the_owner_decides() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(-100, "Group").await.unwrap();

        app.handle_callback(press(5, "ask:allow:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
        assert!(body(&requests[0])["text"].is_null());
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Pending);
    }

    #[tokio::test]
    async fn without_an_owner_nobody_decides() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;
        app.store.request_access(-100, "Group").await.unwrap();

        app.handle_callback(press(5, "ask:allow:-100")).await;

        assert_eq!(telegram.requests().len(), 1);
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Pending);
    }

    #[tokio::test]
    async fn a_stale_button_says_so() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle_callback(press(ADMIN, "ask:allow:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
        assert_eq!(body(&requests[0])["text"], texts::STALE_REQUEST);
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_group_that_cannot_be_left_is_still_forgotten() {
        let telegram = serve(vec![BAD_REQUEST, SENT, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(-100, "Group").await.unwrap();

        app.handle_callback(press(ADMIN, "ask:deny:-100")).await;

        assert_eq!(telegram.requests().len(), 3);
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_old_deny_button_does_not_pull_the_bot_out_of_an_allowed_group() {
        let telegram = serve(vec![DONE, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;

        app.handle_callback(press(ADMIN, "ask:deny:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
        assert_eq!(body(&requests[0])["text"], texts::STALE_REQUEST);
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed);
    }

    #[tokio::test]
    async fn an_old_deny_button_does_not_shut_out_an_allowed_person() {
        let telegram = serve(vec![DONE, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, 5, "Ann").await;

        app.handle_callback(press(ADMIN, "ask:deny:5")).await;

        assert_eq!(telegram.requests().len(), 1);
        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed);
    }

    #[tokio::test]
    async fn the_remove_button_of_a_chat_that_is_not_allowed_does_nothing() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(5, "Ann").await.unwrap();
        app.store.set_access(5, Status::Denied).await.unwrap();

        app.handle_callback(press_in(r#"{"id":5,"type":"private"}"#, 5, "remove"))
            .await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
    }

    #[tokio::test]
    async fn the_remove_button_of_an_allowed_chat_works() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;

        app.handle_callback(press_in(GROUP, 5, "remove")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "deleteMessage");
    }

    #[tokio::test]
    async fn a_member_of_an_allowed_group_can_send_its_tag_message_privately() {
        let telegram = serve(vec![SENT, SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;
        // What `/set_tag_msg` in the group leaves behind.
        app.pending_tag_setups().insert(5, -100);

        app.handle(private_message("Збираємось о сьомій")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["chat_id"], 5);
        assert_eq!(body(&requests[0])["text"], texts::TAG_MESSAGE_UPDATED);
        assert!(app.store.tag_message(-100).await.unwrap().is_some());
        assert_eq!(app.store.access(5).await.unwrap(), None, "not a request");
    }

    #[tokio::test]
    async fn once_the_tag_message_is_sent_the_member_is_a_stranger_again() {
        let telegram = serve(vec![SENT, SENT, SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;
        app.pending_tag_setups().insert(5, -100);

        app.handle(private_message("Збираємось о сьомій")).await;
        app.handle(private_message("/about")).await;

        let sent: Vec<_> = telegram.requests().iter().map(|r| body(r)).collect();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0]["text"], texts::TAG_MESSAGE_UPDATED);
        assert!(sent.iter().all(|sent| sent["text"] != texts::ABOUT));
        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Pending);
    }

    /// The bot's membership in `chat` changing from "member" to `now`, which
    /// is how Telegram describes a member: `"status":"left"` and so on.
    fn membership(chat: &str, now: &str) -> ChatMemberUpdated {
        serde_json::from_str(&format!(
            r#"{{"chat":{chat},"date":1700000000,
                "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},
                "old_chat_member":{{"status":"member","user":{THE_BOT}}},
                "new_chat_member":{{{now},"user":{THE_BOT}}}}}"#
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn a_group_that_removes_the_bot_is_forgotten() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;
        allow(&app, -200, "Other").await;

        app.handle_membership(membership(GROUP, r#""status":"left""#))
            .await;

        assert_eq!(app.store.access(-100).await.unwrap(), None);
        assert!(app.store.access(-200).await.unwrap().is_some());
        assert_eq!(telegram.requests(), NOTHING);
    }

    /// Writes down one message of the chat.
    async fn write_down(app: &App, chat_id: i64) {
        let said = Said::by("Ann", "привіт", 1_700_000_000);
        app.store.write_down(chat_id, 1, &said).await.unwrap();
    }

    #[tokio::test]
    async fn what_was_said_in_a_group_is_forgotten_with_it() {
        let telegram = serve(vec![]).await;
        let rates = serve(vec![]).await;
        // An owner or none: the words of a group are not kept without it.
        let (app, _dir) = app(&telegram, &rates).await;
        write_down(&app, -100).await;
        write_down(&app, -200).await;

        app.handle_membership(membership(GROUP, r#""status":"left""#))
            .await;

        assert_eq!(app.store.count_said(-100).await.unwrap(), 0);
        assert_eq!(app.store.count_said(-200).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_group_that_becomes_a_supergroup_starts_its_history_anew() {
        let telegram = serve(vec![]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;
        for (chat, event) in [
            (
                r#"{"id":-100,"type":"group","title":"Group"}"#,
                r#""migrate_to_chat_id":-1001"#,
            ),
            (
                r#"{"id":-1001,"type":"supergroup","title":"Group"}"#,
                r#""migrate_from_chat_id":-100"#,
            ),
        ] {
            write_down(&app, -100).await;
            write_down(&app, -1001).await;

            app.handle(group_event(chat, event)).await;

            assert_eq!(app.store.count_said(-100).await.unwrap(), 0, "{event}");
            assert_eq!(app.store.count_said(-1001).await.unwrap(), 1, "{event}");
        }
    }

    #[tokio::test]
    async fn a_group_that_bans_the_bot_is_forgotten() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;

        app.handle_membership(membership(GROUP, r#""status":"kicked","until_date":0"#))
            .await;

        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_group_that_keeps_the_bot_keeps_its_access() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        allow(&app, -100, "Group").await;

        app.handle_membership(membership(GROUP, r#""status":"member""#))
            .await;

        assert!(app.store.access(-100).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_person_who_blocks_the_bot_keeps_their_place_on_the_list() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        app.store.request_access(5, "Ann").await.unwrap();
        app.store.set_access(5, Status::Denied).await.unwrap();
        let chat = r#"{"id":5,"type":"private","first_name":"Ann"}"#;

        app.handle_membership(membership(chat, r#""status":"kicked","until_date":0"#))
            .await;

        let access = app.store.access(5).await.unwrap().unwrap();
        assert_eq!(
            access.status,
            Status::Denied,
            "blocking is not a way back in"
        );
    }
}
