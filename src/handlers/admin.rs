//! The owner's panel: `/admin` in their private chat with the bot shows who
//! may use it, and a button by each chat lets them change that.

use std::fmt::Write;

use anyhow::Result;
use frankenstein::methods::{EditMessageTextParams, SendMessageParams};
use frankenstein::types::{
    ButtonStyle, CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup, Message, ReplyMarkup,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::info;

use crate::app::App;
use crate::handlers::access::{self, Action, Press};
use crate::mentions::escape_html;
use crate::store::{Access, Status};
use crate::texts;

/// How many chats the panel lists: Telegram caps both the text of a message
/// and the number of buttons under it.
const SHOWN: usize = 80;

/// How many characters of a name the panel shows.
const NAME_LENGTH: usize = 40;

/// The headings of the panel, in the order the list comes in.
const SECTIONS: [&str; 4] = [
    texts::PANEL_PENDING,
    texts::PANEL_GROUPS,
    texts::PANEL_PEOPLE,
    texts::PANEL_DENIED,
];

/// `/admin`: sends the panel. The caller has checked that it is the owner
/// who asks, in their private chat.
pub async fn open(app: &App, message: &Message) -> Result<()> {
    let (text, keyboard) = render(&app.store.access_list().await?);
    let params = SendMessageParams::builder()
        .chat_id(message.chat.id)
        .text(text)
        .parse_mode(ParseMode::Html)
        .maybe_reply_markup(keyboard.map(ReplyMarkup::InlineKeyboardMarkup))
        .build();
    app.bot.send_message(&params).await?;
    Ok(())
}

/// A press of a button in the panel: carries it out and redraws the panel.
pub async fn press(app: &App, query: &CallbackQuery, press: Press) -> Result<()> {
    if !access::is_owner(app, query.from.id) {
        return access::acknowledge(app, query, None).await;
    }
    let before = access::decide(app, query, press).await?;

    if let Some((chat_id, message_id)) = access::message_of(query) {
        let (text, keyboard) = render(&app.store.access_list().await?);
        let params = EditMessageTextParams::builder()
            .chat_id(chat_id)
            .message_id(message_id)
            .text(text)
            .parse_mode(ParseMode::Html)
            .maybe_reply_markup(keyboard)
            .build();
        // Telegram refuses an edit that changes nothing, which is no trouble.
        if let Err(error) = app.bot.edit_message_text(&params).await {
            info!("could not redraw the panel: {error}");
        }
    }

    let said = match (before, press.action) {
        (None, _) => Some(texts::STALE_REQUEST),
        (Some(_), Action::Deny | Action::Remove) => Some(texts::REMOVED),
        (Some(_), Action::Allow) => None,
    };
    access::acknowledge(app, query, said).await
}

/// The text of the panel, in Telegram's HTML, and the buttons under it: a
/// line and a row of buttons per chat, in the order of `list`.
fn render(list: &[Access]) -> (String, Option<InlineKeyboardMarkup>) {
    if list.is_empty() {
        let text = format!("{}\n\n{}", texts::PANEL_TITLE, texts::PANEL_EMPTY);
        return (text, None);
    }

    let mut text = texts::PANEL_TITLE.to_owned();
    let mut rows = Vec::new();
    let mut section = None;
    for access in list.iter().take(SHOWN) {
        let name = name_of(access);
        if section != Some(section_of(access)) {
            section = Some(section_of(access));
            let count = list
                .iter()
                .filter(|other| Some(section_of(other)) == section)
                .count();
            // Writing into a `String` cannot fail.
            let _ = write!(text, "\n\n{} ({count})", SECTIONS[section_of(access)]);
        }
        let _ = write!(text, "\n• {}", escape_html(&name));
        rows.push(buttons(access, &name));
    }
    if list.len() > SHOWN {
        let more = (list.len() - SHOWN).to_string();
        text.push_str("\n\n");
        text.push_str(&texts::PANEL_MORE.replace("{count}", &more));
    }

    let keyboard = InlineKeyboardMarkup::builder()
        .inline_keyboard(rows)
        .build();
    (text, Some(keyboard))
}

/// Which heading the chat goes under: an index into `SECTIONS`.
fn section_of(access: &Access) -> usize {
    match (access.status, access.is_group()) {
        (Status::Pending, _) => 0,
        (Status::Allowed, true) => 1,
        (Status::Allowed, false) => 2,
        (Status::Denied, _) => 3,
    }
}

/// The row of a chat: a decision to make about one that waits, a way out
/// for any other.
fn buttons(access: &Access, name: &str) -> Vec<InlineKeyboardButton> {
    let chat_id = access.chat_id;
    let button = |text: String, action: &str, style| {
        InlineKeyboardButton::builder()
            .text(text)
            .callback_data(format!("panel:{action}:{chat_id}"))
            .style(style)
            .build()
    };
    if access.status == Status::Pending {
        vec![
            button(format!("✅ {name}"), "allow", ButtonStyle::Success),
            button("🚫".to_owned(), "deny", ButtonStyle::Danger),
        ]
    } else {
        vec![button(format!("🗑 {name}"), "remove", ButtonStyle::Danger)]
    }
}

/// What the panel calls the chat: its name, cut if it is long.
fn name_of(access: &Access) -> String {
    let label = access::label(access);
    if label.chars().count() <= NAME_LENGTH {
        return label;
    }
    let mut cut: String = label.chars().take(NAME_LENGTH - 1).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use frankenstein::types::{CallbackQuery, Message};

    use crate::app::App;
    use crate::store::Status;
    use crate::testing::{
        ADMIN, DONE, NOTHING, SENT, app_with_admin, body, method, private_message,
        private_message_from, serve,
    };
    use crate::texts;

    async fn put(app: &App, chat_id: i64, title: &str, status: Status) {
        app.store.request_access(chat_id, title).await.unwrap();
        app.store.set_access(chat_id, status).await.unwrap();
    }

    /// A press by `from` of a button with `data` in the panel, which is the
    /// bot's message 9 in the owner's private chat.
    fn press(from: u64, data: &str) -> CallbackQuery {
        serde_json::from_str(&format!(
            r#"{{"id":"press-1","from":{{"id":{from},"is_bot":false,"first_name":"Ann"}},
                "chat_instance":"1","data":"{data}","message":{{"message_id":9,
                "date":1700000000,"chat":{{"id":{ADMIN},"type":"private"}}}}}}"#
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn the_owner_sees_who_has_access() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -200, "A group", Status::Pending).await;
        put(&app, -100, "B <group>", Status::Allowed).await;
        put(&app, 5, "Ann", Status::Allowed).await;
        put(&app, 6, "Bob", Status::Denied).await;

        app.handle(private_message_from(ADMIN, "/admin")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        let sent = body(&requests[0]);
        assert_eq!(sent["chat_id"], ADMIN);
        assert_eq!(sent["parse_mode"], "HTML");
        assert_eq!(
            sent["text"],
            "🔐 <b>Доступ до бота</b>\n\n\
             ⏳ Чекають на рішення (1)\n• A group\n\n\
             👥 Групи (1)\n• B &lt;group&gt;\n\n\
             👤 Люди (1)\n• Ann\n\n\
             🚫 Відхилені (1)\n• Bob"
        );
        let rows = sent["reply_markup"]["inline_keyboard"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].as_array().unwrap().len(), 2);
        assert_eq!(rows[0][0]["text"], "✅ A group");
        assert_eq!(rows[0][0]["callback_data"], "panel:allow:-200");
        assert_eq!(rows[0][1]["text"], "🚫");
        assert_eq!(rows[0][1]["callback_data"], "panel:deny:-200");
        assert_eq!(rows[1].as_array().unwrap().len(), 1);
        assert_eq!(rows[1][0]["text"], "🗑 B <group>");
        assert_eq!(rows[1][0]["callback_data"], "panel:remove:-100");
        assert_eq!(rows[2][0]["callback_data"], "panel:remove:5");
        assert_eq!(rows[3][0]["text"], "🗑 Bob");
        assert_eq!(rows[3][0]["callback_data"], "panel:remove:6");
    }

    #[tokio::test]
    async fn an_empty_panel_says_so() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle(private_message_from(ADMIN, "/admin")).await;

        let sent = body(&telegram.requests()[0]);
        let expected = format!("{}\n\n{}", texts::PANEL_TITLE, texts::PANEL_EMPTY);
        assert_eq!(sent["text"], expected);
        assert!(sent["reply_markup"].is_null());
    }

    #[tokio::test]
    async fn nobody_else_gets_the_panel() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, 5, "Ann", Status::Allowed).await;
        put(&app, -100, "Group", Status::Allowed).await;
        let owner_in_a_group: Message = serde_json::from_str(&format!(
            r#"{{"message_id":7,"date":1700000000,
                "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
                "from":{{"id":{ADMIN},"is_bot":false,"first_name":"Owner"}},"text":"/admin"}}"#
        ))
        .unwrap();

        app.handle(private_message("/admin")).await;
        app.handle(owner_in_a_group).await;

        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn a_group_without_a_known_name_is_shown_by_its_id() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "", Status::Allowed).await;

        app.handle(private_message_from(ADMIN, "/admin")).await;

        let sent = body(&telegram.requests()[0]);
        assert_eq!(
            sent["text"],
            "🔐 <b>Доступ до бота</b>\n\n👥 Групи (1)\n• -100"
        );
        assert_eq!(
            sent["reply_markup"]["inline_keyboard"][0][0]["text"],
            "🗑 -100"
        );
    }

    #[tokio::test]
    async fn a_long_name_is_cut() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, &"я".repeat(60), Status::Allowed).await;

        app.handle(private_message_from(ADMIN, "/admin")).await;

        let sent = body(&telegram.requests()[0]);
        let cut = format!("{}…", "я".repeat(39));
        assert_eq!(
            sent["reply_markup"]["inline_keyboard"][0][0]["text"],
            format!("🗑 {cut}")
        );
        assert!(
            sent["text"]
                .as_str()
                .unwrap()
                .ends_with(&format!("• {cut}"))
        );
    }

    #[tokio::test]
    async fn removing_a_group_leaves_it_and_redraws_the_panel() {
        let telegram = serve(vec![DONE, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "B group", Status::Allowed).await;
        put(&app, 5, "Ann", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "panel:remove:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "leaveChat");
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(method(&requests[1]), "editMessageText");
        let edited = body(&requests[1]);
        assert_eq!(edited["chat_id"], ADMIN);
        assert_eq!(edited["message_id"], 9);
        assert_eq!(
            edited["text"],
            "🔐 <b>Доступ до бота</b>\n\n👤 Люди (1)\n• Ann"
        );
        let rows = edited["reply_markup"]["inline_keyboard"]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0]["callback_data"], "panel:remove:5");
        assert_eq!(method(&requests[2]), "answerCallbackQuery");
        assert_eq!(body(&requests[2])["text"], texts::REMOVED);
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn removing_the_last_one_leaves_an_empty_panel() {
        let telegram = serve(vec![SENT, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, 6, "Bob", Status::Denied).await;

        app.handle_callback(press(ADMIN, "panel:remove:6")).await;

        let requests = telegram.requests();
        let edited = body(&requests[0]);
        let expected = format!("{}\n\n{}", texts::PANEL_TITLE, texts::PANEL_EMPTY);
        assert_eq!(edited["text"], expected);
        assert!(edited["reply_markup"].is_null());
        assert_eq!(app.store.access(6).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_request_that_never_reached_the_owner_can_be_allowed_from_the_panel() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Pending).await;

        app.handle_callback(press(ADMIN, "panel:allow:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(
            body(&requests[0])["text"],
            "🔐 <b>Доступ до бота</b>\n\n👥 Групи (1)\n• Group"
        );
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert!(body(&requests[1])["text"].is_null());
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed);
    }

    #[tokio::test]
    async fn a_stale_button_in_the_panel_says_so_and_redraws_it() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle_callback(press(ADMIN, "panel:remove:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert_eq!(body(&requests[1])["text"], texts::STALE_REQUEST);
    }

    #[tokio::test]
    async fn nobody_else_presses_the_buttons_of_the_panel() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(5, "panel:remove:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
        assert!(body(&requests[0])["text"].is_null());
        assert!(app.store.access(-100).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_panel_that_cannot_be_redrawn_still_answers_the_press() {
        const NOT_MODIFIED: (u16, &str) = (
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: message is not modified"}"#,
        );
        let telegram = serve(vec![NOT_MODIFIED, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, 5, "Ann", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "panel:allow:5")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
    }

    #[tokio::test]
    async fn a_long_list_is_cut() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        for number in 1..=85 {
            put(
                &app,
                -number,
                &format!("Group {number:02}"),
                Status::Allowed,
            )
            .await;
        }

        app.handle(private_message_from(ADMIN, "/admin")).await;

        let sent = body(&telegram.requests()[0]);
        let rows = sent["reply_markup"]["inline_keyboard"].as_array().unwrap();
        assert_eq!(rows.len(), 80);
        let text = sent["text"].as_str().unwrap();
        assert!(text.contains("👥 Групи (85)"), "{text}");
        assert!(text.contains("• Group 80\n"), "{text}");
        assert!(!text.contains("Group 81"), "{text}");
        assert!(text.ends_with("\n\n…і ще 5"), "{text}");
    }
}
