//! The door: serves the page and lets players through to their tables.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::Semaphore;
use tokio::time::{Instant, interval, sleep, timeout};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{info, warn};
use uno_link::{EnterAnswer, EnterRequest, HEALTH, Refusal, is_code};

use crate::bot::Bot;
use crate::files::Files;
use crate::room::{Pass, Room, Seen, ToPage};
use crate::table::{Action, Table};

const CONNECTIONS: usize = 500;
/// The first message carries what Telegram says about the person.
const LONGEST_HELLO: usize = 8 * 1024;
const LONGEST_MESSAGE: usize = 2 * 1024;
/// Every connection has a buffer of this size from its first moment on. With
/// the usual 128 KB, silent ones alone could use up the server's memory.
const READ_BUFFER: usize = 4 * 1024;
const MESSAGES_A_SECOND: u32 = 20;
/// Proxies on the way drop a connection that is silent for about 100 seconds.
const PING: Duration = Duration::from_secs(30);
/// A connection silent for longer than this, pings included, is dead.
const SILENCE: Duration = Duration::from_secs(75);
/// A page that does not take a message for so long is gone.
const STUCK: Duration = Duration::from_secs(10);
/// How often, and how many times, a bot that does not answer is asked again.
const ASK_AGAIN: Duration = Duration::from_secs(1);
const TIMES_TO_ASK: u32 = 90;

/// Scripts come from here and from Telegram, and only Telegram's web clients
/// may show the page inside theirs.
const CONTENT_POLICY: &str = "default-src 'none'; script-src 'self' https://telegram.org; \
     style-src 'self'; img-src 'self' data:; connect-src 'self'; font-src 'self'; base-uri 'none'; \
     form-action 'none'; frame-ancestors https://web.telegram.org https://*.telegram.org";

/// The files of the page, built into the program.
const PAGE: [(&str, &str, &[u8]); 7] = [
    ("", HTML, include_bytes!("../page/index.html")),
    ("style.css", CSS, include_bytes!("../page/style.css")),
    ("app.js", SCRIPT, include_bytes!("../page/app.js")),
    ("cards.js", SCRIPT, include_bytes!("../page/cards.js")),
    ("net.js", SCRIPT, include_bytes!("../page/net.js")),
    ("text.js", SCRIPT, include_bytes!("../page/text.js")),
    (
        "unbounded.woff2",
        "font/woff2",
        include_bytes!("../page/unbounded.woff2"),
    ),
];
const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";

pub struct Server {
    pub bot: Bot,
    pub files: Arc<Files>,
    pub hello_within: Duration,
    rooms: Mutex<HashMap<String, Room>>,
    connections: Arc<Semaphore>,
    /// Resolves when the server is told to stop: the tasks below end with it.
    pub stop: CancellationToken,
    pub tasks: TaskTracker,
}

impl Server {
    pub fn new(bot: Bot, files: Files, hello_within: Duration) -> Self {
        Self {
            bot,
            files: Arc::new(files),
            hello_within,
            rooms: Mutex::default(),
            connections: Arc::new(Semaphore::new(CONNECTIONS)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }
    }

    fn rooms(&self) -> MutexGuard<'_, HashMap<String, Room>> {
        self.rooms.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn room(&self, code: &str) -> Option<Room> {
        self.rooms().get(code).cloned()
    }

    /// The room of the table with this code, opened by `table` if there is none.
    pub fn room_or(self: &Arc<Self>, code: &str, table: impl FnOnce() -> Table) -> Room {
        let mut rooms = self.rooms();
        if let Some(room) = rooms.get(code) {
            return room.clone();
        }
        let (room, work) = Room::new(table(), Arc::clone(&self.files), self.bot.clone());
        rooms.insert(code.to_owned(), room.clone());
        drop(rooms);

        let server = Arc::clone(self);
        let code = code.to_owned();
        self.tasks.spawn(async move {
            let stop = server.stop.clone();
            tokio::select! {
                () = stop.cancelled() => {}
                () = work => {}
            }
            server.rooms().remove(&code);
        });
        room
    }
}

pub fn router(server: Arc<Server>) -> Router {
    Router::new()
        .route(HEALTH, get(|| async { "ok" }))
        .route("/ws", get(connect))
        .route(
            "/",
            get(|headers: HeaderMap| async move { file("", &headers) }),
        )
        .route(
            "/{name}",
            get(
                |Path(name): Path<String>, headers: HeaderMap| async move { file(&name, &headers) },
            ),
        )
        .with_state(server)
}

fn file(name: &str, asked: &HeaderMap) -> Response {
    let Some((_, kind, content)) = PAGE.iter().find(|(known, _, _)| *known == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    let tag = format!("\"{:016x}\"", hasher.finish());
    let headers = [
        (header::CONTENT_TYPE, *kind),
        // Kept by the browser, but asked about each time: a deploy shows at once.
        (header::CACHE_CONTROL, "no-cache"),
        (header::ETAG, tag.as_str()),
        (header::CONTENT_SECURITY_POLICY, CONTENT_POLICY),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    let known = asked.get(header::IF_NONE_MATCH);
    // A proxy that compressed the page marks the tag as weak.
    if known.is_some_and(|known| known.as_bytes().ends_with(tag.as_bytes())) {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    (headers, *content).into_response()
}

/// Whether the request comes from the page of this very server.
fn from_our_page(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let (Some(origin), Some(host)) = (text(header::ORIGIN), text(header::HOST)) else {
        return false;
    };
    let origin = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"));
    origin.is_some_and(|origin| origin.eq_ignore_ascii_case(host))
}

async fn connect(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !from_our_page(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(permit) = Arc::clone(&server.connections).try_acquire_owned() else {
        warn!("too many connections: one is turned away");
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .read_buffer_size(READ_BUFFER)
        .max_message_size(LONGEST_HELLO)
        .max_frame_size(LONGEST_HELLO)
        .on_upgrade(async move |socket| {
            let work = {
                let server = Arc::clone(&server);
                async move {
                    let stop = server.stop.clone();
                    tokio::select! {
                        () = stop.cancelled() => {}
                        () = converse(&server, socket) => {}
                    }
                    drop(permit);
                }
            };
            // Tracked, so that a server that stops waits for its pages to be let go.
            server.tasks.track_future(work).await;
        })
}

/// What a page says first.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Hello {
    Enter { code: String, init_data: String },
    Back { code: String, key: String },
}

type Out = SplitSink<WebSocket, Message>;
type In = SplitStream<WebSocket>;

async fn converse(server: &Arc<Server>, socket: WebSocket) {
    let (mut out, mut from_page) = socket.split();
    let hello = timeout(server.hello_within, next_text(&mut from_page)).await;
    let Ok(Some(hello)) = hello else {
        return;
    };
    let Ok(hello) = serde_json::from_str(&hello) else {
        return;
    };
    match admit(server, hello, &mut out, &mut from_page).await {
        Ok((room, seen)) => {
            let page = seen.page;
            talk(&room, seen, &mut out, &mut from_page).await;
            room.left(page).await;
        }
        Err(Some(reason)) => {
            say(&mut out, ToPage::Refused { reason }.text()).await;
        }
        Err(None) => {}
    }
    let _ = timeout(STUCK, out.close()).await;
}

/// Finds out who is there and opens their page at the table. An error
/// without a reason is a page that has gone.
async fn admit(
    server: &Arc<Server>,
    hello: Hello,
    out: &mut Out,
    from_page: &mut In,
) -> Result<(Room, Seen), Option<Refusal>> {
    let unknown = Some(Refusal::UnknownTable);
    let (room, pass) = match hello {
        Hello::Enter { code, init_data } if is_code(&code) => {
            let request = EnterRequest { code, init_data };
            let answer = ask_bot(server, &request, out, from_page)
                .await
                .ok_or(None)?;
            match answer {
                EnterAnswer::Refused { reason } => return Err(Some(reason)),
                EnterAnswer::Welcome {
                    user_id: id,
                    name,
                    host_id,
                    round,
                } => {
                    let code = request.code;
                    info!(code, id, "somebody came in");
                    let room = server.room_or(&code, || {
                        Table::open(code.clone(), host_id, round + 1, Instant::now())
                    });
                    (room, Pass::Person { id, name })
                }
            }
        }
        Hello::Back { code, key } => (server.room(&code).ok_or(unknown)?, Pass::Key(key)),
        Hello::Enter { .. } => return Err(unknown),
    };
    let seen = room.enter(pass).await.ok_or(unknown)?;
    Ok((room, seen))
}

/// Asks the bot who is there. While it does not answer the page is told to
/// wait; `None` when the page leaves first, or the bot never answers.
async fn ask_bot(
    server: &Server,
    request: &EnterRequest,
    out: &mut Out,
    from_page: &mut In,
) -> Option<EnterAnswer> {
    let ask = async {
        for time in 0..TIMES_TO_ASK {
            match server.bot.enter(request).await {
                Ok(answer) => return Some(answer),
                Err(error) => warn!("the bot does not say who is there: {error}"),
            }
            if time == 0 {
                say(out, ToPage::Wait.text()).await;
            }
            sleep(ASK_AGAIN).await;
        }
        None
    };
    let gone = async { while next_text(from_page).await.is_some() {} };
    tokio::select! {
        answer = ask => answer,
        () = gone => None,
    }
}

/// Carries messages between the page and the room until either is done.
async fn talk(room: &Room, mut seen: Seen, out: &mut Out, from_page: &mut In) {
    let mut ping = interval(PING);
    let mut heard_at = Instant::now();
    let mut second = Instant::now();
    let mut messages = 0;
    loop {
        tokio::select! {
            told = seen.told.recv() => {
                let Some(text) = told else { return };
                if !say(out, text).await {
                    return;
                }
            }
            message = from_page.next() => {
                let Some(Ok(message)) = message else { return };
                heard_at = Instant::now();
                if heard_at - second >= Duration::from_secs(1) {
                    second = heard_at;
                    messages = 0;
                }
                messages += 1;
                if messages > MESSAGES_A_SECOND {
                    return;
                }
                let text = match message {
                    Message::Text(text) if text.len() <= LONGEST_MESSAGE => text,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    _ => return,
                };
                let Ok(action) = serde_json::from_str::<Action>(&text) else { return };
                room.act(seen.page, action).await;
            }
            _ = ping.tick() => {
                if heard_at.elapsed() > SILENCE || !send(out, Message::Ping(Vec::new().into())).await {
                    return;
                }
            }
        }
    }
}

async fn next_text(from_page: &mut In) -> Option<String> {
    loop {
        match from_page.next().await?.ok()? {
            Message::Text(text) => return Some(text.to_string()),
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Binary(_) | Message::Close(_) => return None,
        }
    }
}

async fn say(out: &mut Out, text: String) -> bool {
    send(out, Message::Text(text.into())).await
}

/// Returns whether the page took the message.
async fn send(out: &mut Out, message: Message) -> bool {
    matches!(timeout(STUCK, out.send(message)).await, Ok(Ok(())))
}
