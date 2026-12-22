//! The owner's menu: `/admin` in their private chat with the bot opens it,
//! and every tap redraws the same message.

use anyhow::Result;
use frankenstein::methods::{EditMessageTextParams, SendMessageParams, SetMyCommandsParams};
use frankenstein::types::{
    BotCommandScope, BotCommandScopeChat, CallbackQuery, Message, ReplyMarkup,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::{info, warn};

use crate::app::App;
use crate::command::Command;
use crate::handlers::access::{self, Action};
use crate::handlers::admin_screens::{
    self as screens, Health, Holdings, Origin, Screen, Section, Tap,
};
use crate::store::{Access, Status};
use crate::telegram::Bot;
use crate::texts;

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

/// Puts `/admin` into the `/` menu of the owner's private chat with the
/// bot, and of that chat only. It cannot be done for an owner who never
/// started the bot, which is no reason not to run.
pub async fn list_command(bot: &Bot, admin_id: u64, with_uno: bool) {
    let Ok(chat_id) = i64::try_from(admin_id) else {
        return;
    };
    let scope = BotCommandScopeChat::builder().chat_id(chat_id).build();
    let params = SetMyCommandsParams::builder()
        .commands(Command::owner_menu(with_uno))
        .scope(BotCommandScope::Chat(scope))
        .build();
    if let Err(error) = bot.set_my_commands(&params).await {
        warn!("could not put /admin into the owner's command menu: {error}");
    }
}

/// A tap on a button of the menu: shows the screen it leads to, in place
/// of the one it was on.
pub async fn tap(app: &App, query: &CallbackQuery, tap: Tap) -> Result<()> {
    if !access::is_owner(app, query.from.id) {
        return access::acknowledge(app, query, None).await;
    }

    let (screen, said) = match tap {
        Tap::Home => (screens::home(&app.store.access_list().await?), None),
        Tap::List(origin) => (list(app, origin).await?, None),
        Tap::Chat { chat_id, origin } => match app.store.access(chat_id).await? {
            Some(access) => (chat(app, &access, origin).await?, None),
            None => (list(app, origin).await?, Some(texts::STALE_REQUEST)),
        },
        Tap::Act {
            action,
            chat_id,
            origin,
        } => {
            let access = app.store.access(chat_id).await?;
            let allowed_group = (access.as_ref())
                .filter(|access| access.is_group() && access.status == Status::Allowed);
            match allowed_group {
                // One mistaken tap must not pull the bot out of a group.
                Some(group) if action == Action::Remove => (screens::confirm(group, origin), None),
                _ => act(app, query, action, chat_id, origin).await?,
            }
        }
        Tap::Sure { chat_id, origin } => act(app, query, Action::Remove, chat_id, origin).await?,
        Tap::Status => {
            let health = Health {
                version: env!("CARGO_PKG_VERSION"),
                downloads: app.downloader.is_some(),
                members: app.members.is_some(),
            };
            let list = app.store.access_list().await?;
            (screens::status(&health, &list), None)
        }
        Tap::Noop => return access::acknowledge(app, query, None).await,
    };
    show(app, query, screen).await;
    access::acknowledge(app, query, said).await
}

/// Carries out `action` and tells what to show next and what to say:
/// the chat again once it is allowed, the list it was in otherwise.
async fn act(
    app: &App,
    query: &CallbackQuery,
    action: Action,
    chat_id: i64,
    origin: Origin,
) -> Result<(Screen, Option<&'static str>)> {
    if access::decide(app, query, action, chat_id).await?.is_none() {
        return Ok((list(app, origin).await?, Some(texts::STALE_REQUEST)));
    }
    if action == Action::Allow
        && let Some(access) = app.store.access(chat_id).await?
    {
        // It has moved to another section: "back" leads there.
        let origin = Origin {
            section: Section::of(&access),
            page: 0,
        };
        return Ok((chat(app, &access, origin).await?, None));
    }
    Ok((list(app, origin).await?, Some(texts::REMOVED)))
}

async fn list(app: &App, origin: Origin) -> Result<Screen> {
    Ok(screens::list(&app.store.access_list().await?, origin))
}

/// The page of a chat, with what the bot keeps for it if it is a group.
async fn chat(app: &App, access: &Access, origin: Origin) -> Result<Screen> {
    let holdings = if access.is_group() {
        Some(Holdings {
            has_tag_message: app.store.tag_message(access.chat_id).await?.is_some(),
            pack: (app.store.pack(access.chat_id).await?).map(|pack| pack.name),
            said: app.store.count_said(access.chat_id).await?,
        })
    } else {
        None
    };
    Ok(screens::chat(access, holdings.as_ref(), origin))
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

    const BAD_REQUEST: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
    );

    fn standing(app_status: Option<crate::store::Access>) -> Option<Status> {
        app_status.map(|access| access.status)
    }

    #[tokio::test]
    async fn a_tap_on_a_chat_shows_its_page() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;
        let pack = crate::store::Pack {
            name: "pack".to_owned(),
            owner_id: 5,
        };
        app.store.set_pack(-100, &pack).await.unwrap();

        app.handle_callback(press(ADMIN, "adm:chat:-100:g:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        let text = body(&requests[0])["text"].as_str().unwrap().to_owned();
        assert!(
            text.starts_with("👥 <b>Group</b>\nID: <code>-100</code>\n"),
            "{text}"
        );
        assert!(text.contains("Повідомлення для тегування: немає"), "{text}");
        assert!(text.contains("https://t.me/addstickers/pack"), "{text}");
        let rows = &body(&requests[0])["reply_markup"]["inline_keyboard"];
        assert_eq!(rows[0][0]["callback_data"], "adm:remove:-100:g:0");
        assert!(body(&requests[1])["text"].is_null());
    }

    #[tokio::test]
    async fn allowing_from_the_page_shows_the_chat_allowed() {
        let telegram = serve(vec![SENT, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, 5, "Ann", Status::Pending).await;

        app.handle_callback(press(ADMIN, "adm:allow:5:p:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "sendMessage");
        assert_eq!(body(&requests[0])["chat_id"], 5);
        assert_eq!(body(&requests[0])["text"], texts::ACCESS_GRANTED);
        assert_eq!(method(&requests[1]), "editMessageText");
        let text = body(&requests[1])["text"].as_str().unwrap().to_owned();
        assert!(text.contains("✅ Дозволено з "), "{text}");
        let rows = &body(&requests[1])["reply_markup"]["inline_keyboard"];
        assert_eq!(rows[0][0]["callback_data"], "adm:remove:5:u:0");
        assert_eq!(rows[1][0]["callback_data"], "adm:list:u:0");
        assert!(body(&requests[2])["text"].is_null());
        assert_eq!(
            standing(app.store.access(5).await.unwrap()),
            Some(Status::Allowed)
        );
    }

    #[tokio::test]
    async fn denying_a_waiting_group_leaves_it_and_returns_to_the_list() {
        let telegram = serve(vec![DONE, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Pending).await;
        put(&app, 5, "Ann", Status::Pending).await;

        app.handle_callback(press(ADMIN, "adm:deny:-100:p:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "leaveChat");
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(method(&requests[1]), "editMessageText");
        assert_eq!(body(&requests[1])["text"], "<b>⏳ Запити (1)</b>");
        assert_eq!(method(&requests[2]), "answerCallbackQuery");
        assert_eq!(body(&requests[2])["text"], texts::REMOVED);
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn denying_a_waiting_person_moves_them_to_the_denied() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, 5, "Ann", Status::Pending).await;

        app.handle_callback(press(ADMIN, "adm:deny:5:p:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            body(&requests[0])["text"],
            "<b>⏳ Запити (0)</b>\n\nТут поки порожньо."
        );
        assert_eq!(
            standing(app.store.access(5).await.unwrap()),
            Some(Status::Denied)
        );
    }

    #[tokio::test]
    async fn removing_an_allowed_group_asks_first() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:remove:-100:g:0"))
            .await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(
            body(&requests[0])["text"],
            "Прибрати групу «Group»? Бот вийде з неї."
        );
        let rows = &body(&requests[0])["reply_markup"]["inline_keyboard"];
        assert_eq!(rows[0][0]["callback_data"], "adm:chat:-100:g:0");
        assert_eq!(rows[1][0]["callback_data"], "adm:sure:-100:g:0");
        assert!(body(&requests[1])["text"].is_null());
        assert_eq!(
            standing(app.store.access(-100).await.unwrap()),
            Some(Status::Allowed)
        );
    }

    #[tokio::test]
    async fn confirming_removes_the_group_and_leaves_it() {
        let telegram = serve(vec![DONE, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:sure:-100:g:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "leaveChat");
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(
            body(&requests[1])["text"],
            "<b>👥 Групи (0)</b>\n\nТут поки порожньо."
        );
        assert_eq!(body(&requests[2])["text"], texts::REMOVED);
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_group_that_cannot_be_left_is_removed_all_the_same() {
        let telegram = serve(vec![BAD_REQUEST, SENT, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:sure:-100:g:0")).await;

        assert_eq!(telegram.requests().len(), 3);
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn cancelling_goes_back_to_the_chat() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:chat:-100:g:0")).await;

        let text = body(&telegram.requests()[0])["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(text.starts_with("👥 <b>Group</b>"), "{text}");
        assert_eq!(
            standing(app.store.access(-100).await.unwrap()),
            Some(Status::Allowed)
        );
    }

    #[tokio::test]
    async fn removing_a_person_needs_no_confirmation() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, 5, "Ann", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:remove:5:u:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            body(&requests[0])["text"],
            "<b>👤 Люди (0)</b>\n\nТут поки порожньо."
        );
        assert_eq!(body(&requests[1])["text"], texts::REMOVED);
        assert_eq!(app.store.access(5).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_waiting_group_is_removed_without_confirmation() {
        let telegram = serve(vec![DONE, SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Pending).await;

        app.handle_callback(press(ADMIN, "adm:remove:-100:p:0"))
            .await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(method(&requests[0]), "leaveChat");
        assert_eq!(app.store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_chat_that_left_the_list_is_reported_stale() {
        for data in [
            "adm:chat:-100:g:0",
            "adm:allow:-100:g:0",
            "adm:sure:-100:g:0",
        ] {
            let telegram = serve(vec![SENT, DONE, DONE]).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app_with_admin(&telegram, &rates).await;
            put(&app, -200, "Other", Status::Allowed).await;

            app.handle_callback(press(ADMIN, data)).await;

            let requests = telegram.requests();
            assert_eq!(requests.len(), 2, "{data}");
            assert_eq!(method(&requests[0]), "editMessageText", "{data}");
            assert_eq!(body(&requests[0])["text"], "<b>👥 Групи (1)</b>", "{data}");
            assert_eq!(body(&requests[1])["text"], texts::STALE_REQUEST, "{data}");
            assert_eq!(app.store.access(-100).await.unwrap(), None, "{data}");
        }
    }

    #[tokio::test]
    async fn an_old_deny_button_in_the_menu_does_not_pull_the_bot_out_of_an_allowed_group() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:deny:-100:p:0")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(
            body(&requests[0])["text"],
            "<b>⏳ Запити (0)</b>\n\nТут поки порожньо."
        );
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert_eq!(body(&requests[1])["text"], texts::STALE_REQUEST);
        assert_eq!(
            standing(app.store.access(-100).await.unwrap()),
            Some(Status::Allowed)
        );
    }

    #[tokio::test]
    async fn nobody_else_acts_through_the_menu() {
        for data in [
            "adm:sure:-100:g:0",
            "adm:deny:-100:g:0",
            "adm:chat:-100:g:0",
        ] {
            let telegram = serve(vec![DONE, DONE]).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app_with_admin(&telegram, &rates).await;
            put(&app, -100, "Group", Status::Allowed).await;

            app.handle_callback(press(5, data)).await;

            let requests = telegram.requests();
            assert_eq!(requests.len(), 1, "{data}");
            assert_eq!(method(&requests[0]), "answerCallbackQuery", "{data}");
            assert!(body(&requests[0])["text"].is_null(), "{data}");
            let access = app.store.access(-100).await.unwrap();
            assert_eq!(standing(access), Some(Status::Allowed), "{data}");
        }
    }

    #[tokio::test]
    async fn a_tap_on_the_status_shows_it() {
        let telegram = serve(vec![SENT, DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;
        put(&app, -100, "Group", Status::Allowed).await;

        app.handle_callback(press(ADMIN, "adm:status")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "editMessageText");
        let text = body(&requests[0])["text"].as_str().unwrap().to_owned();
        let version = format!("Версія: {}\n", env!("CARGO_PKG_VERSION"));
        assert!(text.contains(&version), "{text}");
        assert!(
            text.contains(texts::DOWNLOADS_OFF),
            "the test bot has none: {text}"
        );
        assert!(text.contains(texts::MEMBERS_OFF), "{text}");
        assert!(text.contains("👥 Групи: 1"), "{text}");
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
    }

    #[tokio::test]
    async fn the_owner_gets_the_panel_in_their_own_command_menu() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        super::list_command(&app.bot, ADMIN, false).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "setMyCommands");
        let sent = body(&requests[0]);
        assert_eq!(sent["scope"]["type"], "chat");
        assert_eq!(sent["scope"]["chat_id"], ADMIN);
        assert_eq!(sent["commands"][0]["command"], "admin");
        assert_eq!(sent["commands"][1]["command"], "tag_all");
    }

    #[tokio::test]
    async fn an_owner_who_never_started_the_bot_does_not_stop_it_from_starting() {
        const NO_CHAT: (u16, &str) = (
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
        );
        let telegram = serve(vec![NO_CHAT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app_with_admin(&telegram, &rates).await;

        super::list_command(&app.bot, ADMIN, false).await;

        assert_eq!(telegram.requests().len(), 1);
    }
}
