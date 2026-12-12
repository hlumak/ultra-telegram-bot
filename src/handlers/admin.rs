//! The owner's menu: `/admin` in their private chat with the bot opens it,
//! and every tap redraws the same message.

use anyhow::Result;
use frankenstein::methods::{EditMessageTextParams, SendMessageParams};
use frankenstein::types::{CallbackQuery, Message, ReplyMarkup};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::info;

use crate::app::App;
use crate::handlers::access;
use crate::handlers::admin_screens::{self as screens, Screen, Tap};

/// `/admin`: sends the menu. The caller has checked that it is the owner
/// who asks, in their private chat.
pub async fn open(app: &App, message: &Message) -> Result<()> {
    let screen = screens::home(&app.store.access_list().await?);
    let params = SendMessageParams::builder()
        .chat_id(message.chat.id)
        .text(screen.text)
        .parse_mode(ParseMode::Html)
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(screen.keyboard))
        .build();
    app.bot.send_message(&params).await?;
    Ok(())
}

/// A tap on a button of the menu: shows the screen it leads to, in place
/// of the one it was on.
pub async fn tap(app: &App, query: &CallbackQuery, tap: Tap) -> Result<()> {
    if !access::is_owner(app, query.from.id) {
        return access::acknowledge(app, query, None).await;
    }

    let list = app.store.access_list().await?;
    let screen = match tap {
        Tap::Home => screens::home(&list),
        Tap::List(origin) => screens::list(&list, origin),
        Tap::Chat { .. } | Tap::Act { .. } | Tap::Sure { .. } | Tap::Status | Tap::Noop => {
            return access::acknowledge(app, query, None).await;
        }
    };
    show(app, query, screen).await;
    access::acknowledge(app, query, None).await
}

/// Puts `screen` in place of the message the tapped button is under.
async fn show(app: &App, query: &CallbackQuery, screen: Screen) {
    let Some((chat_id, message_id)) = access::message_of(query) else {
        return;
    };
    let params = EditMessageTextParams::builder()
        .chat_id(chat_id)
        .message_id(message_id)
        .text(screen.text)
        .parse_mode(ParseMode::Html)
        .reply_markup(screen.keyboard)
        .build();
    // Telegram refuses an edit that changes nothing, which is no trouble.
    if let Err(error) = app.bot.edit_message_text(&params).await {
        info!("could not redraw the menu: {error}");
    }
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

    /// A tap by `from` on a button with `data` in the menu, which is the
    /// bot's message 9 in the owner's private chat.
    fn press(from: u64, data: &str) -> CallbackQuery {
        serde_json::from_str(&format!(
            r#"{{"id":"press-1","from":{{"id":{from},"is_bot":false,"first_name":"Ann"}},
                "chat_instance":"1","data":"{data}","message":{{"message_id":9,
                "date":1700000000,"chat":{{"id":{ADMIN},"type":"private"}}}}}}"#
        ))
        .unwrap()
    }

    const NOT_MODIFIED: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: message is not modified"}"#,
    );

    #[tokio::test]
    async fn the_owner_opens_the_menu() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle(private_message_from(ADMIN, "/admin")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        let sent = body(&requests[0]);
        assert_eq!(sent["chat_id"], ADMIN);
        assert_eq!(sent["parse_mode"], "HTML");
        assert_eq!(sent["text"], texts::PANEL_TITLE);
        let rows = sent["reply_markup"]["inline_keyboard"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1][0]["text"], "👥 Групи (1)");
        assert_eq!(rows[1][0]["callback_data"], "adm:list:g:0");
    }

    #[tokio::test]
    async fn nobody_else_gets_the_menu() {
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
    async fn a_tap_on_a_section_redraws_the_message() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "B <group>", Status::Allowed).await;
        put(&app, 5, "Ann", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:list:g:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        let edited = body(&requests[0]);
        assert_eq!(edited["chat_id"], ADMIN);
        assert_eq!(edited["message_id"], 9);
        assert_eq!(edited["parse_mode"], "HTML");
        assert_eq!(edited["text"], "<b>👥 Групи (1)</b>");
        let rows = edited["reply_markup"]["inline_keyboard"]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0]["text"], "B <group>");
        assert_eq!(rows[0][0]["callback_data"], "adm:chat:-100:g:0");
        assert_eq!(rows[1][0]["callback_data"], "adm:home");
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert_eq!(body(&requests[1])["callback_query_id"], "press-1");
        assert!(body(&requests[1])["text"].is_null());
    }

    #[tokio::test]
    async fn a_tap_on_home_goes_back() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle_callback(press(ADMIN, "adm:home")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(body(&requests[0])["text"], texts::PANEL_TITLE);
        let rows = &body(&requests[0])["reply_markup"]["inline_keyboard"];
        assert_eq!(rows.as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn the_page_indicator_only_answers() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle_callback(press(ADMIN, "adm:noop")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
    }

    #[tokio::test]
    async fn nobody_else_taps_the_menu() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(5, "adm:list:g:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
        assert!(body(&requests[0])["text"].is_null());
    }

    #[tokio::test]
    async fn a_button_of_the_old_panel_opens_the_menu() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "panel:remove:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(body(&requests[0])["text"], texts::PANEL_TITLE);
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        let access = app.store.access(-100).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Allowed, "the old button did nothing");
    }

    #[tokio::test]
    async fn nobody_else_presses_a_button_of_the_old_panel() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle_callback(press(5, "panel:remove:-100")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
    }

    #[tokio::test]
    async fn a_menu_that_cannot_be_redrawn_still_answers_the_tap() {
        let telegram = serve(vec![NOT_MODIFIED, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        app.handle_callback(press(ADMIN, "adm:home")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
    }
}
