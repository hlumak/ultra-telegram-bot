//! `/uno`: gathers a group at a table of UNO. The game itself is a Mini App
//! served by `ultra-uno`, a program next to the bot: here is the message about
//! the table in the group, and the answers to what that program asks.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use frankenstein::methods::{EditMessageTextParams, GetChatMemberParams, SendMessageParams};
use frankenstein::types::{
    ChatMember, InlineKeyboardButton, InlineKeyboardMarkup, Message, ReplyMarkup,
};
use frankenstein::{AsyncTelegramApi, Error, ParseMode};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, info, warn};
use uno_link::{
    EnterAnswer, EnterRequest, HEALTH, Place, Refusal, Stage, TableAnswer, TableReport,
};

use crate::app::App;
use crate::config::UnoConfig;
use crate::handlers::access;
use crate::init_data::{self, Invalid, Key};
use crate::mentions::escape_html;
use crate::store::UnoTable;
use crate::telegram::{Bot, Target, is_group, reply_text};
use crate::texts;

/// A message is changed no more often than this, or Telegram objects.
const EDIT_EVERY: Duration = Duration::from_secs(3);
/// The longest wait before trying again to change a message.
const LONGEST_WAIT: Duration = Duration::from_mins(1);

/// How long the web server may take to say that it is up.
const HEALTH_WITHIN: Duration = Duration::from_secs(2);
/// How long Telegram may take to say who is in a group. The web server
/// waits for the whole answer a little longer.
const MEMBER_WITHIN: Duration = Duration::from_secs(10);

/// How long a table counts after the web server last told about it, in
/// seconds. It tells every 5 minutes.
const SILENCE: i64 = 15 * 60;
/// The same for a table nobody has opened yet.
const UNOPENED: i64 = 30 * 60;

/// What the bot needs for the game.
pub struct Uno {
    /// The short name of the Mini App.
    app: String,
    key: Key,
    pub secret: String,
    web: SocketAddr,
    edit_every: Duration,
    /// Held while a message about a table is sent or changed: two at a time
    /// could leave the older state on top.
    messages: tokio::sync::Mutex<()>,
    /// What the groups are yet to be shown, by the code of the table. A table
    /// that is here has a task that shows it.
    unshown: Mutex<HashMap<String, Unshown>>,
    tasks: TaskTracker,
    stopping: CancellationToken,
}

#[derive(Default)]
struct Unshown {
    /// The message about the table no longer shows how it stands.
    stale: bool,
    /// Messages the table is done with.
    done: Vec<Farewell>,
}

/// The last change of a message: its final text, and no button.
struct Farewell {
    chat_id: i64,
    message_id: i32,
    text: String,
}

impl Uno {
    pub fn new(config: &UnoConfig, bot_token: &str) -> Self {
        Self {
            app: config.app.clone(),
            key: Key::of(bot_token),
            secret: config.secret.clone(),
            web: config.web_address,
            edit_every: EDIT_EVERY,
            messages: tokio::sync::Mutex::default(),
            unshown: Mutex::default(),
            tasks: TaskTracker::new(),
            stopping: CancellationToken::new(),
        }
    }

    /// Changes messages more often than Telegram would like, for the tests.
    #[cfg(test)]
    #[must_use]
    pub fn hurried(mut self, edit_every: Duration) -> Self {
        self.edit_every = edit_every;
        self
    }

    /// Makes the changes that wait for their turn, and no more after them.
    pub async fn finish(&self) {
        self.stopping.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }

    fn unshown(&self) -> MutexGuard<'_, HashMap<String, Unshown>> {
        self.unshown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn web_server_is_up(&self, app: &App) -> bool {
        let answer = (app.bot.http())
            .get(format!("http://{}{HEALTH}", self.web))
            .timeout(HEALTH_WITHIN)
            .send()
            .await;
        match answer.and_then(reqwest::Response::error_for_status) {
            Ok(_) => true,
            Err(error) => {
                warn!("the UNO web server does not answer: {error}");
                false
            }
        }
    }

    /// The button under the message about a table.
    fn button(&self, app: &App, table: &UnoTable) -> InlineKeyboardMarkup {
        let label = match table.stage {
            Some(Stage::Playing { .. }) => texts::UNO_OPEN_BUTTON,
            Some(Stage::Finished { .. }) => texts::UNO_AGAIN_BUTTON,
            Some(Stage::Waiting { .. } | Stage::Closed) | None => texts::UNO_JOIN_BUTTON,
        };
        // A button that opens a Mini App by itself works only in private chats.
        let link = format!(
            "https://t.me/{}/{}?startapp={}",
            app.bot_username, self.app, table.code
        );
        let button = InlineKeyboardButton::builder()
            .text(label)
            .url(link)
            .build();
        InlineKeyboardMarkup::builder()
            .inline_keyboard(vec![vec![button]])
            .build()
    }
}

/// `/uno`: posts a message with the way to the table of the group.
pub async fn command(app: &App, uno: &Uno, message: &Message) -> Result<()> {
    if !is_group(message) {
        reply_text(&app.bot, message, texts::GROUP_ONLY).await?;
        return Ok(());
    }
    if !uno.web_server_is_up(app).await {
        reply_text(&app.bot, message, texts::UNO_UNAVAILABLE).await?;
        return Ok(());
    }

    let _turn = uno.messages.lock().await;
    let target = Target::of(message);
    let old = app.store.uno_table(target.chat_id).await?;
    let live = (old.as_ref())
        .filter(|table| is_alive(table) && !matches!(table.stage, Some(Stage::Finished { .. })));
    let (table, farewell) = if let Some(table) = live {
        // The new button has to work for as long as that of a new table.
        app.store
            .renew_unopened_uno_table(&table.code, now())
            .await?;
        (table.clone(), describe(table.stage.as_ref()))
    } else {
        let table = UnoTable {
            chat_id: target.chat_id,
            code: new_code()?,
            thread_id: target.thread_id,
            message_id: None,
            host_id: host(message),
            round: 0,
            stage: None,
            heard_at: now(),
        };
        // Known before it is posted: somebody may be quick to open it.
        app.store.set_uno_table(&table).await?;
        info!(chat = target.chat_id, code = table.code, "a table of UNO");
        let ending = ending(old.as_ref().and_then(|table| table.stage.as_ref()));
        (table, ending)
    };

    let posted = post(app, uno, &table, target.thread_id).await?;
    app.store
        .set_uno_message(&table.code, target.thread_id, posted)
        .await?;
    if let Some(message_id) = old.and_then(|table| table.message_id) {
        let farewell = Farewell {
            chat_id: target.chat_id,
            message_id,
            text: farewell,
        };
        if let Err(error) = farewell.say(&app.bot).await {
            warn!("could not take the button off an old table: {error}");
        }
    }
    Ok(())
}

/// Who opened the page, and may they come to the table?
pub async fn enter(app: &App, uno: &Uno, request: &EnterRequest) -> Result<EnterAnswer> {
    let refused = |reason| Ok(EnterAnswer::Refused { reason });
    let opened = match init_data::check(&request.init_data, &uno.key, now()) {
        Ok(opened) => opened,
        Err(invalid) => {
            if invalid == Invalid::Forged {
                warn!("somebody opened UNO with data Telegram did not sign");
            }
            return refused(Refusal::Expired);
        }
    };
    let table = app.store.uno_table_by_code(&request.code).await?;
    let Some(table) = table.filter(|table| is_alive(table) && opened.start_param == table.code)
    else {
        return refused(Refusal::UnknownTable);
    };
    if !access::serves(app, table.chat_id, opened.user_id).await? {
        return refused(Refusal::NotServed);
    }
    if !may_be_member(&app.bot, table.chat_id, opened.user_id).await {
        return refused(Refusal::NotAMember);
    }
    Ok(EnterAnswer::Welcome {
        user_id: opened.user_id,
        name: opened.first_name,
        host_id: table.host_id,
        round: table.round,
    })
}

/// Hears how a table stands, and has the group's message show it.
pub async fn table(app: &Arc<App>, uno: &Uno, report: TableReport) -> Result<TableAnswer> {
    let Some(table) = app.store.uno_table_by_code(&report.code).await? else {
        return Ok(TableAnswer::Gone);
    };
    if !access::serves_chat(app, table.chat_id).await? {
        return Ok(TableAnswer::Gone);
    }
    if table.stage == Some(Stage::Closed) {
        return Ok(if report.stage == Stage::Closed {
            TableAnswer::Ok
        } else {
            TableAnswer::Gone
        });
    }
    if report.round < table.round {
        return Ok(TableAnswer::Ok);
    }

    app.store
        .hear_of_uno_table(&report.code, report.round, &report.stage, now())
        .await?;
    let next_round = report.round > table.round && table.round > 0;
    if !next_round && table.stage.as_ref() == Some(&report.stage) {
        return Ok(TableAnswer::Ok);
    }

    let last_words = if report.stage == Stage::Closed {
        Some(ending(table.stage.as_ref()))
    } else if next_round {
        // The bot may have missed the end of the round.
        Some(match &table.stage {
            Some(stage @ Stage::Finished { .. }) => describe(Some(stage)),
            _ => over(texts::UNO_OVER),
        })
    } else {
        None
    };
    let farewell = last_words
        .zip(table.message_id)
        .map(|(text, message_id)| Farewell {
            chat_id: table.chat_id,
            message_id,
            text,
        });
    show(app, uno, report.code, farewell);
    Ok(TableAnswer::Ok)
}

/// Has the group shown how the table stands now, after `farewell` to the
/// message it is done with.
fn show(app: &Arc<App>, uno: &Uno, code: String, farewell: Option<Farewell>) {
    let mut unshown = uno.unshown();
    let has_task = unshown.contains_key(&code);
    let change = unshown.entry(code.clone()).or_default();
    change.stale = true;
    change.done.extend(farewell);
    if !has_task {
        uno.tasks.spawn(keep_showing(Arc::clone(app), code));
    }
}

/// Shows the group every change of a table, or the last of those that came
/// too fast one after another. Ends when there is nothing more to show.
async fn keep_showing(app: Arc<App>, code: String) {
    let Some(uno) = &app.uno else { return };
    let mut wait = uno.edit_every;
    loop {
        let change = {
            let mut unshown = uno.unshown();
            let change = unshown.get_mut(&code).map(std::mem::take);
            let Some(change) = change.filter(|change| change.stale || !change.done.is_empty())
            else {
                unshown.remove(&code);
                return;
            };
            change
        };

        match show_now(&app, uno, &code, &change).await {
            Ok(()) => wait = uno.edit_every,
            Err(Unshowable::ForNow(pause)) if !uno.stopping.is_cancelled() => {
                let mut unshown = uno.unshown();
                let newer = unshown.entry(code.clone()).or_default();
                newer.stale |= change.stale;
                newer.done.splice(..0, change.done);
                wait = (wait * 2).min(LONGEST_WAIT).max(pause);
            }
            Err(Unshowable::ForNow(_)) => warn!(code, "a change of a table stays unshown"),
            Err(Unshowable::Broken(error)) => warn!(code, "cannot show a table: {error:#}"),
        }
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = uno.stopping.cancelled() => {}
        }
    }
}

/// Why a change was not shown.
enum Unshowable {
    /// It may work later, after this long at least.
    ForNow(Duration),
    Broken(anyhow::Error),
}

impl From<anyhow::Error> for Unshowable {
    fn from(error: anyhow::Error) -> Self {
        Self::Broken(error)
    }
}

async fn show_now(app: &App, uno: &Uno, code: &str, change: &Unshown) -> Result<(), Unshowable> {
    let _turn = uno.messages.lock().await;
    for farewell in &change.done {
        settle(farewell.say(&app.bot).await)?;
    }
    let table = app.store.uno_table_by_code(code).await?;
    let Some(table) = table.filter(|table| change.stale && table.stage != Some(Stage::Closed))
    else {
        return Ok(());
    };

    let Some(message_id) = table.message_id else {
        return match post(app, uno, &table, table.thread_id).await {
            Ok(message_id) => {
                let thread_id = table.thread_id;
                app.store
                    .set_uno_message(code, thread_id, message_id)
                    .await?;
                Ok(())
            }
            // Not again unless it is certain that nothing was posted.
            Err(error) if was_not_sent(&error) => settle(Err(error)),
            Err(error) => Err(Unshowable::Broken(error.into())),
        };
    };
    let params = EditMessageTextParams::builder()
        .chat_id(table.chat_id)
        .message_id(message_id)
        .text(describe(table.stage.as_ref()))
        .parse_mode(ParseMode::Html)
        .reply_markup(uno.button(app, &table))
        .build();
    settle(app.bot.edit_message_text(&params).await.map(drop))
}

/// Tells a change that may still work from one that is made, or never will be.
fn settle(outcome: Result<(), Error>) -> Result<(), Unshowable> {
    match outcome {
        Err(Error::Api(refusal)) if refusal.error_code == 429 => {
            let pause = refusal.parameters.and_then(|asked| asked.retry_after);
            Err(Unshowable::ForNow(Duration::from_secs(
                pause.unwrap_or_default().into(),
            )))
        }
        Err(Error::Api(refusal)) if refusal.error_code < 500 => {
            // Somebody deleted the message, or it shows the same already.
            debug!(
                "a message about a table stays as it is: {}",
                refusal.description
            );
            Ok(())
        }
        Err(Error::Api(_) | Error::HttpReqwest(_)) => Err(Unshowable::ForNow(Duration::ZERO)),
        Err(error) => {
            warn!("Telegram's answer about a table is unclear: {error}");
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

/// Whether Telegram surely has not got the request that ended so.
fn was_not_sent(error: &Error) -> bool {
    match error {
        Error::Api(refusal) => refusal.error_code == 429,
        Error::HttpReqwest(error) => error.is_connect(),
        _ => false,
    }
}

impl Farewell {
    async fn say(&self, bot: &Bot) -> Result<(), Error> {
        let params = EditMessageTextParams::builder()
            .chat_id(self.chat_id)
            .message_id(self.message_id)
            .text(self.text.as_str())
            .parse_mode(ParseMode::Html)
            .build();
        bot.edit_message_text(&params).await.map(drop)
    }
}

/// Posts a new message about the table and returns its id.
async fn post(
    app: &App,
    uno: &Uno,
    table: &UnoTable,
    thread_id: Option<i32>,
) -> Result<i32, Error> {
    let params = SendMessageParams::builder()
        .chat_id(table.chat_id)
        .maybe_message_thread_id(thread_id)
        .text(describe(table.stage.as_ref()))
        .parse_mode(ParseMode::Html)
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(uno.button(app, table)))
        .build();
    Ok(app.bot.send_message(&params).await?.result.message_id)
}

/// How the table stands, in HTML.
fn describe(stage: Option<&Stage>) -> String {
    let mut text = format!("{}\n\n", texts::UNO_TITLE);
    let mut list = |title: &str, players: &[String]| {
        text.push_str(title);
        for player in players {
            let _ = write!(text, "\n• {}", name(player));
        }
    };
    match stage {
        Some(Stage::Waiting { players }) if !players.is_empty() => {
            list(texts::UNO_GATHERING, players);
        }
        Some(Stage::Waiting { .. }) | None => text.push_str(texts::UNO_NOBODY_YET),
        Some(Stage::Playing { players }) => list(texts::UNO_PLAYING, players),
        Some(Stage::Finished { places }) => {
            text.push_str(texts::UNO_FINISHED);
            for place in places {
                let _ = write!(text, "\n{}", standing(place));
            }
        }
        Some(Stage::Closed) => text.push_str(texts::UNO_OVER),
    }
    text
}

/// What is left to say about a table that is no more, given how it last stood.
fn ending(stage: Option<&Stage>) -> String {
    match stage {
        Some(Stage::Finished { .. }) => describe(stage),
        Some(Stage::Playing { .. } | Stage::Closed) => over(texts::UNO_OVER),
        Some(Stage::Waiting { .. }) | None => over(texts::UNO_NOBODY_STARTED),
    }
}

fn over(how: &str) -> String {
    format!("{}\n\n{how}", texts::UNO_TITLE)
}

/// "🥈 Макс — 3 карти".
fn standing(place: &Place) -> String {
    let medal = match place.place {
        1 => "🥇".to_owned(),
        2 => "🥈".to_owned(),
        3 => "🥉".to_owned(),
        other => format!("{other}."),
    };
    let name = name(&place.name);
    match place.cards {
        Some(0) => format!("{medal} <b>{name}</b>"),
        Some(cards) => format!("{medal} {name} — {}", texts::cards(cards)),
        None => format!("{medal} {name} — {}", texts::UNO_LEFT),
    }
}

/// A name as HTML, set apart so that one written from right to left does not
/// turn around what stands next to it.
fn name(name: &str) -> String {
    format!("\u{2068}{}\u{2069}", escape_html(name))
}

fn is_alive(table: &UnoTable) -> bool {
    let counts_for = match table.stage {
        Some(Stage::Closed) => return false,
        Some(_) => SILENCE,
        None => UNOPENED,
    };
    now().saturating_sub(table.heard_at) < counts_for
}

/// Who asked for the table: nobody we know when an admin did it anonymously.
fn host(message: &Message) -> Option<u64> {
    let known = message
        .from
        .as_ref()
        .filter(|_| message.sender_chat.is_none());
    known.map(|user| user.id)
}

/// Whether the person is in the group, as far as Telegram can say. It
/// promises to say only to admins, so somebody it says nothing about is let
/// in: they have the link, and it was posted only there.
async fn may_be_member(bot: &Bot, chat_id: i64, user_id: u64) -> bool {
    const NOT_THERE: [&str; 3] = [
        "user not found",
        "member not found",
        "PARTICIPANT_ID_INVALID",
    ];

    let params = GetChatMemberParams::builder()
        .chat_id(chat_id)
        .user_id(user_id)
        .build();
    match timeout(MEMBER_WITHIN, bot.get_chat_member(&params)).await {
        Ok(Ok(answer)) => match answer.result {
            ChatMember::Left(_) | ChatMember::Kicked(_) => false,
            ChatMember::Restricted(member) => member.is_member,
            _ => true,
        },
        Ok(Err(Error::Api(refusal)))
            if (NOT_THERE.iter()).any(|reason| refusal.description.contains(reason)) =>
        {
            false
        }
        Ok(Err(error)) => {
            warn!(chat_id, user_id, "cannot tell who is in the group: {error}");
            true
        }
        Err(_) => {
            warn!(
                chat_id,
                user_id, "Telegram does not tell who is in the group"
            );
            true
        }
    }
}

/// Seconds since 1970.
fn now() -> i64 {
    (SystemTime::now().duration_since(UNIX_EPOCH))
        .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX))
}

/// The code of a new table: 132 random bits nobody can guess.
fn new_code() -> Result<String> {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut random = [0; 22];
    getrandom::fill(&mut random).map_err(|error| anyhow!("no random numbers: {error}"))?;
    Ok(random
        .map(|byte| char::from(LETTERS[usize::from(byte % 64)]))
        .iter()
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use uno_link::{EnterAnswer, EnterRequest, Place, Refusal, Stage, TableAnswer, TableReport};

    use crate::app::App;
    use crate::init_data::signed;
    use crate::store::{Status, UnoTable};
    use crate::testing::{
        NOTHING, SENT, Server, app, app_with_uno, body, group_message, method, private_message,
        serve,
    };
    use crate::texts;

    use super::now;

    const UP: (u16, &str) = (200, r#""ok""#);
    const MEMBER: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"status":"member",
            "user":{"id":5,"is_bot":false,"first_name":"Ann"}}}"#,
    );
    const LEFT: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"status":"left",
            "user":{"id":5,"is_bot":false,"first_name":"Ann"}}}"#,
    );
    const KICKED: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"status":"kicked","until_date":0,
            "user":{"id":5,"is_bot":false,"first_name":"Ann"}}}"#,
    );
    const NOBODY: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: user not found"}"#,
    );
    const CANNOT_SAY: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,"description":"Bad Request: CHAT_ADMIN_REQUIRED"}"#,
    );
    const TOO_FAST: (u16, &str) = (
        429,
        r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 0",
            "parameters":{"retry_after":0}}"#,
    );
    const NO_MESSAGE: (u16, &str) = (
        400,
        r#"{"ok":false,"error_code":400,
            "description":"Bad Request: message to edit not found"}"#,
    );

    const CODE: &str = "AAAAAAAAAAAAAAAAAAAAAA";

    fn waiting(players: &[&str]) -> Stage {
        Stage::Waiting {
            players: players.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    fn playing(players: &[&str]) -> Stage {
        Stage::Playing {
            players: players.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    fn finished() -> Stage {
        let place = |place, name: &str, cards| Place {
            place,
            name: name.to_owned(),
            cards,
        };
        Stage::Finished {
            places: vec![
                place(1, "Оля", Some(0)),
                place(2, "Макс", Some(3)),
                place(3, "Іра", Some(11)),
                place(4, "Назар", None),
            ],
        }
    }

    /// A table of the group -100, whose message is 8.
    fn known(round: u32, stage: Option<Stage>) -> UnoTable {
        UnoTable {
            chat_id: -100,
            code: CODE.to_owned(),
            thread_id: None,
            message_id: Some(8),
            host_id: Some(5),
            round,
            stage,
            heard_at: now(),
        }
    }

    async fn stored(app: &App) -> UnoTable {
        app.store.uno_table(-100).await.unwrap().unwrap()
    }

    async fn report(app: &Arc<App>, round: u32, stage: Stage) -> TableAnswer {
        let report = TableReport {
            code: CODE.to_owned(),
            round,
            stage,
        };
        super::table(app, app.uno.as_ref().unwrap(), report)
            .await
            .unwrap()
    }

    /// The answer to user 5, who opened the table `opened` with data signed `age` seconds ago.
    async fn enter(app: &App, code: &str, opened: &str, age: i64) -> EnterAnswer {
        let signed_at = (now() - age).to_string();
        let fields = [
            ("auth_date", signed_at.as_str()),
            ("start_param", opened),
            ("user", r#"{"id":5,"first_name":"Ann","last_name":"Lee"}"#),
        ];
        let request = EnterRequest {
            code: code.to_owned(),
            init_data: signed("1:test", &fields),
        };
        super::enter(app, app.uno.as_ref().unwrap(), &request)
            .await
            .unwrap()
    }

    fn refused(reason: Refusal) -> EnterAnswer {
        EnterAnswer::Refused { reason }
    }

    /// Lets everything that waits to be shown be shown.
    async fn settle(app: &App) {
        app.uno.as_ref().unwrap().finish().await;
    }

    /// The requests to Telegram, once there are `count` of them.
    async fn sent(telegram: &Server, count: usize) -> Vec<String> {
        for _ in 0..500 {
            if telegram.requests().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let requests = telegram.requests();
        assert_eq!(requests.len(), count, "{requests:#?}");
        requests
    }

    fn text(request: &str) -> String {
        body(request)["text"].as_str().unwrap().to_owned()
    }

    /// The only button under a message, if there is one.
    fn button(request: &str) -> Option<(String, String)> {
        let body = body(request);
        let button = body.pointer("/reply_markup/inline_keyboard/0/0")?;
        let field = |name: &str| button[name].as_str().unwrap().to_owned();
        Some((field("text"), field("url")))
    }

    fn link(code: &str) -> String {
        format!("https://t.me/multi_bot/uno?startapp={code}")
    }

    #[tokio::test]
    async fn uno_posts_the_way_to_a_new_table() {
        let telegram = serve(vec![SENT]).await;
        let web = serve(vec![UP]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;

        app.handle(group_message("/uno")).await;

        let requests = sent(&telegram, 1).await;
        assert_eq!(method(&requests[0]), "sendMessage");
        assert_eq!(body(&requests[0])["chat_id"], -100);
        let table = stored(&app).await;
        assert!(uno_link::is_code(&table.code), "{}", table.code);
        let (label, url) = button(&requests[0]).unwrap();
        assert_eq!(label, texts::UNO_JOIN_BUTTON);
        assert_eq!(url, link(&table.code));
        assert_eq!((table.message_id, table.host_id), (Some(9), Some(5)));
        assert_eq!((table.round, table.stage), (0, None));
    }

    #[tokio::test]
    async fn an_anonymous_admin_is_nobodys_host() {
        let telegram = serve(vec![SENT]).await;
        let web = serve(vec![UP]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let mut message = group_message("/uno");
        message.sender_chat = Some(message.chat.clone());

        app.handle(message).await;

        assert_eq!(stored(&app).await.host_id, None);
    }

    #[tokio::test]
    async fn uno_is_for_groups() {
        let telegram = serve(vec![SENT]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;

        app.handle(private_message("/uno")).await;

        let requests = telegram.requests();
        assert_eq!(text(&requests[0]), texts::GROUP_ONLY);
    }

    #[tokio::test]
    async fn without_the_web_server_uno_says_so() {
        let telegram = serve(vec![SENT, SENT]).await;
        let gone = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &gone).await;
        app.handle(group_message("/uno")).await;
        let broken = serve(vec![(500, "{}")]).await;
        let (other, _other_dir) = app_with_uno(&telegram, &broken).await;
        other.handle(group_message("/uno")).await;

        let requests = sent(&telegram, 2).await;
        assert_eq!(text(&requests[0]), texts::UNO_UNAVAILABLE);
        assert_eq!(text(&requests[1]), texts::UNO_UNAVAILABLE);
        assert_eq!(app.store.uno_table(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn without_the_game_uno_is_a_message_like_any_other() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("/uno")).await;
        assert_eq!(telegram.requests(), NOTHING);

        app.handle(private_message("/uno")).await;
        let requests = telegram.requests();
        assert_eq!(text(&requests[0]), texts::NO_PENDING_REQUEST);
    }

    #[tokio::test]
    async fn a_second_uno_brings_the_same_table_down_the_chat() {
        let telegram = serve(vec![SENT, SENT]).await;
        let web = serve(vec![UP]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let table = known(1, Some(waiting(&["Оля"])));
        app.store.set_uno_table(&table).await.unwrap();

        app.handle(group_message("/uno")).await;

        let requests = sent(&telegram, 2).await;
        assert!(text(&requests[0]).contains("Оля"));
        assert_eq!(button(&requests[0]).unwrap().1, link(CODE));
        assert_eq!(method(&requests[1]), "editMessageText");
        assert_eq!(body(&requests[1])["message_id"], 8);
        assert_eq!(button(&requests[1]), None);
        let moved = UnoTable {
            message_id: Some(9),
            ..table
        };
        assert_eq!(stored(&app).await, moved);
    }

    #[tokio::test]
    async fn a_table_that_is_over_or_silent_gives_way_to_a_new_one() {
        let silent = |stage, seconds| UnoTable {
            heard_at: now() - seconds,
            ..known(1, stage)
        };
        let over = [
            known(1, Some(finished())),
            known(1, Some(Stage::Closed)),
            silent(Some(playing(&["Оля", "Макс"])), 15 * 60 + 5),
            silent(None, 30 * 60 + 5),
        ];
        for table in over {
            let telegram = serve(vec![SENT, SENT]).await;
            let web = serve(vec![UP]).await;
            let (app, _dir) = app_with_uno(&telegram, &web).await;
            app.store.set_uno_table(&table).await.unwrap();

            app.handle(group_message("/uno")).await;

            let new = stored(&app).await;
            assert_ne!(new.code, CODE, "{table:?}");
            assert_eq!((new.round, new.stage), (0, None));
            let requests = sent(&telegram, 2).await;
            assert_eq!(body(&requests[1])["message_id"], 8);
            assert_eq!(button(&requests[1]), None);
            if table.stage == Some(finished()) {
                assert!(text(&requests[1]).contains("Макс"), "the result stays");
            }
        }

        let telegram = serve(vec![SENT, SENT]).await;
        let web = serve(vec![UP]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let quiet = silent(None, 29 * 60);
        app.store.set_uno_table(&quiet).await.unwrap();
        app.handle(group_message("/uno")).await;
        let same = stored(&app).await;
        assert_eq!(same.code, CODE);
        assert!(now() - same.heard_at < 60, "the new button works for long");
    }

    #[tokio::test]
    async fn a_member_of_the_group_is_let_in() {
        let telegram = serve(vec![MEMBER]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let table = known(3, Some(finished()));
        app.store.set_uno_table(&table).await.unwrap();

        let welcome = EnterAnswer::Welcome {
            user_id: 5,
            name: "Ann".to_owned(),
            host_id: Some(5),
            round: 3,
        };
        assert_eq!(enter(&app, CODE, CODE, 60).await, welcome);
        let requests = telegram.requests();
        assert_eq!(method(&requests[0]), "getChatMember");
        assert_eq!(body(&requests[0])["user_id"], 5);
        assert_eq!(body(&requests[0])["chat_id"], -100);
    }

    #[tokio::test]
    async fn whoever_does_not_belong_at_the_table_is_refused() {
        let telegram = serve(vec![]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let other = "BBBBBBBBBBBBBBBBBBBBBB";
        let unknown = refused(Refusal::UnknownTable);
        assert_eq!(enter(&app, CODE, CODE, 0).await, unknown);

        app.store.set_uno_table(&known(1, None)).await.unwrap();
        let day = 24 * 60 * 60;
        let expired = refused(Refusal::Expired);
        assert_eq!(enter(&app, CODE, CODE, day + 5).await, expired);
        assert_eq!(enter(&app, CODE, other, 0).await, unknown);
        assert_eq!(enter(&app, other, other, 0).await, unknown);
        let forged = EnterRequest {
            code: CODE.to_owned(),
            init_data: format!("auth_date={}&start_param={CODE}&hash=00", now()),
        };
        let uno = app.uno.as_ref().unwrap();
        assert_eq!(super::enter(&app, uno, &forged).await.unwrap(), expired);

        let closed = known(1, Some(Stage::Closed));
        app.store.set_uno_table(&closed).await.unwrap();
        assert_eq!(enter(&app, CODE, CODE, 0).await, unknown);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn only_a_member_may_play() {
        let telegram = serve(vec![LEFT, KICKED, NOBODY, CANNOT_SAY]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        app.store.set_uno_table(&known(1, None)).await.unwrap();

        for _ in 0..3 {
            let answer = enter(&app, CODE, CODE, 0).await;
            assert_eq!(answer, refused(Refusal::NotAMember));
        }
        // Telegram promises to tell only admins: who cannot be checked is let in.
        let answer = enter(&app, CODE, CODE, 0).await;
        assert!(matches!(answer, EnterAnswer::Welcome { .. }));
        // Now it does not answer at all.
        let answer = enter(&app, CODE, CODE, 0).await;
        assert!(matches!(answer, EnterAnswer::Welcome { .. }));
    }

    #[tokio::test]
    async fn a_group_that_lost_its_access_has_no_game() {
        let telegram = serve(vec![MEMBER]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let mut app = Arc::into_inner(app).unwrap();
        app.admin_id = Some(42);
        let app = Arc::new(app);
        app.store.set_uno_table(&known(1, None)).await.unwrap();
        app.store.request_access(-100, "Group").await.unwrap();

        let answer = enter(&app, CODE, CODE, 0).await;
        assert_eq!(answer, refused(Refusal::NotServed));
        let answer = report(&app, 1, waiting(&["Оля"])).await;
        assert_eq!(answer, TableAnswer::Gone);

        (app.store.set_access(-100, Status::Allowed).await).unwrap();
        let answer = enter(&app, CODE, CODE, 0).await;
        assert!(matches!(answer, EnterAnswer::Welcome { .. }));
    }

    #[tokio::test]
    async fn the_message_shows_how_the_table_stands() {
        let telegram = serve(vec![SENT; 3]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        app.store.set_uno_table(&known(0, None)).await.unwrap();

        let stages = [
            waiting(&["<b>Оля</b>"]),
            playing(&["<b>Оля</b>", "Макс & Co"]),
            finished(),
        ];
        for (number, stage) in stages.into_iter().enumerate() {
            assert_eq!(report(&app, 1, stage.clone()).await, TableAnswer::Ok);
            let requests = sent(&telegram, number + 1).await;
            assert_eq!(method(&requests[number]), "editMessageText");
            assert_eq!(body(&requests[number])["message_id"], 8);
            assert_eq!(body(&requests[number])["parse_mode"], "HTML");
            assert_eq!(button(&requests[number]).unwrap().1, link(CODE));
            assert_eq!(stored(&app).await.stage, Some(stage));
        }

        let requests = telegram.requests();
        let waiting = text(&requests[0]);
        assert!(waiting.contains("&lt;b&gt;Оля&lt;/b&gt;"), "{waiting}");
        let playing = text(&requests[1]);
        assert!(playing.contains("Макс &amp; Co"), "{playing}");
        let finished = text(&requests[2]);
        for part in ["🥇", "Оля", "3 карти", "11 карт", texts::UNO_LEFT] {
            assert!(finished.contains(part), "no {part} in {finished}");
        }
        let labels = requests.iter().map(|request| button(request).unwrap().0);
        let expected = [
            texts::UNO_JOIN_BUTTON,
            texts::UNO_OPEN_BUTTON,
            texts::UNO_AGAIN_BUTTON,
        ];
        assert_eq!(labels.collect::<Vec<_>>(), expected);
    }

    #[tokio::test]
    async fn the_same_report_only_says_that_the_table_is_alive() {
        let telegram = serve(vec![SENT]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let quiet = UnoTable {
            heard_at: now() - 600,
            ..known(2, Some(playing(&["Оля", "Макс"])))
        };
        app.store.set_uno_table(&quiet).await.unwrap();

        let stage = playing(&["Оля", "Макс"]);
        assert_eq!(report(&app, 2, stage.clone()).await, TableAnswer::Ok);
        assert!(stored(&app).await.heard_at >= now() - 5);
        // A round that has passed changes nothing.
        assert_eq!(report(&app, 1, finished()).await, TableAnswer::Ok);
        assert_eq!(stored(&app).await.stage, Some(stage));
        settle(&app).await;
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn a_burst_of_changes_ends_with_the_last_one() {
        let telegram = serve(vec![SENT; 20]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        app.store.set_uno_table(&known(1, None)).await.unwrap();

        let names = ["а", "б", "в", "г", "ґ", "д", "е", "є", "Остання"];
        for count in 1..=names.len() {
            report(&app, 1, waiting(&names[..count])).await;
        }
        settle(&app).await;

        let requests = telegram.requests();
        assert!(requests.len() < names.len(), "{}", requests.len());
        assert!(text(requests.last().unwrap()).contains("Остання"));
    }

    #[tokio::test]
    async fn the_next_round_gets_a_message_of_its_own() {
        let telegram = serve(vec![SENT; 2]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let table = UnoTable {
            thread_id: Some(3),
            ..known(1, Some(finished()))
        };
        app.store.set_uno_table(&table).await.unwrap();

        report(&app, 2, waiting(&["Макс"])).await;

        let requests = sent(&telegram, 2).await;
        assert_eq!(method(&requests[0]), "editMessageText");
        assert_eq!(body(&requests[0])["message_id"], 8);
        assert!(text(&requests[0]).contains("🥇"), "the result stays");
        assert_eq!(button(&requests[0]), None);
        assert_eq!(method(&requests[1]), "sendMessage");
        assert_eq!(body(&requests[1])["message_thread_id"], 3);
        assert!(text(&requests[1]).contains("Макс"));
        assert_eq!(button(&requests[1]).unwrap().1, link(CODE));
        settle(&app).await;
        let table = stored(&app).await;
        assert_eq!((table.round, table.message_id), (2, Some(9)));
    }

    #[tokio::test]
    async fn a_closed_table_loses_its_button_and_stays_closed() {
        let endings = [
            (Some(waiting(&["Оля"])), texts::UNO_NOBODY_STARTED),
            (None, texts::UNO_NOBODY_STARTED),
            (Some(finished()), "🥇"),
        ];
        for (stage, ending) in endings {
            let telegram = serve(vec![SENT]).await;
            let web = serve(vec![]).await;
            let (app, _dir) = app_with_uno(&telegram, &web).await;
            app.store.set_uno_table(&known(1, stage)).await.unwrap();

            assert_eq!(report(&app, 1, Stage::Closed).await, TableAnswer::Ok);
            let requests = sent(&telegram, 1).await;
            assert!(text(&requests[0]).contains(ending), "{requests:?}");
            assert_eq!(button(&requests[0]), None);

            assert_eq!(report(&app, 1, Stage::Closed).await, TableAnswer::Ok);
            let answer = report(&app, 1, waiting(&["Оля"])).await;
            assert_eq!(answer, TableAnswer::Gone);
            assert_eq!(stored(&app).await.stage, Some(Stage::Closed));
        }
    }

    #[tokio::test]
    async fn a_table_nobody_asked_for_is_gone() {
        let telegram = serve(vec![]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let answer = report(&app, 1, waiting(&["Оля"])).await;
        assert_eq!(answer, TableAnswer::Gone);
    }

    #[tokio::test]
    async fn a_change_telegram_put_off_is_made_later() {
        let telegram = serve(vec![TOO_FAST, SENT, SENT]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        app.store.set_uno_table(&known(1, None)).await.unwrap();

        report(&app, 1, waiting(&["Оля"])).await;

        let requests = sent(&telegram, 2).await;
        assert_eq!(text(&requests[0]), text(&requests[1]));
        settle(&app).await;
        assert_eq!(telegram.requests().len(), 2);
    }

    #[tokio::test]
    async fn a_change_telegram_refused_is_let_go() {
        let telegram = serve(vec![NO_MESSAGE, SENT]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        app.store.set_uno_table(&known(1, None)).await.unwrap();

        report(&app, 1, waiting(&["Оля"])).await;
        sent(&telegram, 1).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        settle(&app).await;

        assert_eq!(telegram.requests().len(), 1);
    }

    #[tokio::test]
    async fn no_message_is_posted_twice_over_an_unclear_answer() {
        // Telegram took the message, but its answer got lost on the way.
        let telegram = serve(vec![SENT, (200, "{"), SENT]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let table = known(1, Some(finished()));
        app.store.set_uno_table(&table).await.unwrap();

        report(&app, 2, waiting(&["Макс"])).await;
        sent(&telegram, 2).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        settle(&app).await;

        assert_eq!(telegram.requests().len(), 2);
    }

    #[tokio::test]
    async fn an_unclear_answer_about_the_old_message_does_not_hold_up_the_new_one() {
        let telegram = serve(vec![(200, "{"), SENT]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let table = known(1, Some(finished()));
        app.store.set_uno_table(&table).await.unwrap();

        report(&app, 2, waiting(&["Макс"])).await;

        let requests = sent(&telegram, 2).await;
        assert_eq!(method(&requests[1]), "sendMessage");
    }

    #[test]
    fn cards_are_counted_in_ukrainian() {
        let counted = [1, 2, 4, 5, 11, 14, 21, 22, 25, 101].map(texts::cards);
        let expected = [
            "1 карта",
            "2 карти",
            "4 карти",
            "5 карт",
            "11 карт",
            "14 карт",
            "21 карта",
            "22 карти",
            "25 карт",
            "101 карта",
        ];
        assert_eq!(counted, expected);
    }

    #[test]
    fn codes_do_not_repeat() {
        let codes: std::collections::HashSet<String> =
            (0..100).map(|_| super::new_code().unwrap()).collect();
        assert_eq!(codes.len(), 100);
        assert!(codes.iter().all(|code| uno_link::is_code(code)));
    }
}
