//! The whole server, between a stand-in for the bot and the pages of players.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use uno::config::Config;
use uno_link::{
    ENTER, EnterAnswer, EnterRequest, Refusal, SECRET_HEADER, Stage, TABLE, TableAnswer,
    TableReport,
};

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const CODE: &str = "AAAAAAAAAAAAAAAAAAAAAA";
/// Longer than anything here should take.
const PATIENCE: Duration = Duration::from_secs(10);

/// The bot, as the server sees it.
#[derive(Clone)]
struct Bot {
    address: SocketAddr,
    state: Arc<Mutex<BotState>>,
}

struct BotState {
    up: bool,
    wants_tables: bool,
    asked: usize,
    reports: Vec<TableReport>,
}

impl Bot {
    async fn start() -> Self {
        let state = Arc::new(Mutex::new(BotState {
            up: true,
            wants_tables: true,
            asked: 0,
            reports: Vec::new(),
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route(ENTER, post(enter))
            .route(TABLE, post(table))
            .with_state(Arc::clone(&state));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { address, state }
    }

    fn set_up(&self, up: bool) {
        self.state.lock().unwrap().up = up;
    }

    fn stages(&self) -> Vec<Stage> {
        let state = self.state.lock().unwrap();
        state.reports.iter().map(|one| one.stage.clone()).collect()
    }

    /// Waits for a report that `wanted` recognizes.
    async fn heard(&self, wanted: impl Fn(&Stage) -> bool) {
        let heard = async {
            while !self.stages().iter().any(&wanted) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let heard = timeout(PATIENCE, heard).await;
        assert!(heard.is_ok(), "heard only {:?}", self.stages());
    }
}

fn check(state: &BotState, headers: &HeaderMap) -> Result<(), StatusCode> {
    assert_eq!(headers[SECRET_HEADER], SECRET);
    if state.up {
        Ok(())
    } else {
        Err(StatusCode::SERVICE_UNAVAILABLE)
    }
}

/// `<id>:<name>` is let in, the name of a refusal is refused.
async fn enter(
    State(state): State<Arc<Mutex<BotState>>>,
    headers: HeaderMap,
    Json(request): Json<EnterRequest>,
) -> Result<Json<EnterAnswer>, StatusCode> {
    let mut state = state.lock().unwrap();
    state.asked += 1;
    check(&state, &headers)?;
    let refused = |reason| Ok(Json(EnterAnswer::Refused { reason }));
    match request.init_data.as_str() {
        "expired" => refused(Refusal::Expired),
        "unknown_table" => refused(Refusal::UnknownTable),
        "not_a_member" => refused(Refusal::NotAMember),
        "not_served" => refused(Refusal::NotServed),
        person => {
            let (id, name) = person.split_once(':').unwrap();
            Ok(Json(EnterAnswer::Welcome {
                user_id: id.parse().unwrap(),
                name: name.to_owned(),
                host_id: Some(1),
                round: 0,
            }))
        }
    }
}

async fn table(
    State(state): State<Arc<Mutex<BotState>>>,
    headers: HeaderMap,
    Json(report): Json<TableReport>,
) -> Result<Json<TableAnswer>, StatusCode> {
    let mut state = state.lock().unwrap();
    check(&state, &headers)?;
    state.reports.push(report);
    Ok(Json(if state.wants_tables {
        TableAnswer::Ok
    } else {
        TableAnswer::Gone
    }))
}

struct Server {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Server {
    async fn start(bot: &Bot, games: &Path) -> Self {
        Self::start_waiting(bot, games, Duration::from_millis(500)).await
    }

    async fn start_waiting(bot: &Bot, games: &Path, hello_within: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let config = Config {
            bot: bot.address,
            web: address,
            secret: SECRET.to_owned(),
            games: games.to_owned(),
            hello_within,
        };
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(uno::serve(listener, config, async move {
            let _ = stopped.await;
        }));
        Self {
            address,
            stop,
            task,
        }
    }

    async fn stop(self) {
        self.stop.send(()).unwrap();
        timeout(PATIENCE, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    async fn get(&self, path: &str) -> reqwest::Response {
        (reqwest::get(format!("http://{}{path}", self.address)).await).unwrap()
    }
}

/// A server with its bot and an empty folder for the games: keep the folder.
async fn server() -> (Server, Bot, TempDir) {
    let games = tempfile::tempdir().unwrap();
    let bot = Bot::start().await;
    let server = Server::start(&bot, games.path()).await;
    (server, bot, games)
}

/// A page open in somebody's Telegram.
struct Page(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Page {
    async fn open(server: &Server) -> Self {
        let origin = format!("http://{}", server.address);
        Self::open_from(server, &origin).await.unwrap()
    }

    async fn open_from(
        server: &Server,
        origin: &str,
    ) -> Result<Self, tokio_tungstenite::tungstenite::Error> {
        let mut request = format!("ws://{}/ws", server.address).into_client_request()?;
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
        Ok(Self(connect_async(request).await?.0))
    }

    /// Opens a page as the person and waits until they are in. Returns their key.
    async fn enter(server: &Server, person: &str) -> (Self, String) {
        let mut page = Self::open(server).await;
        page.say(json!({"type": "enter", "code": CODE, "init_data": person}))
            .await;
        let key = page.hears("welcome").await["key"]
            .as_str()
            .unwrap()
            .to_owned();
        (page, key)
    }

    async fn say(&mut self, message: Value) {
        (self.0.send(Message::text(message.to_string())).await).unwrap();
    }

    /// The next message, or `None` when the server closed the connection.
    async fn next(&mut self) -> Option<Value> {
        loop {
            match timeout(PATIENCE, self.0.next()).await.expect("a message") {
                Some(Ok(Message::Text(text))) => {
                    return Some(serde_json::from_str(&text).unwrap());
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    /// The next message of this type, past any others.
    async fn hears(&mut self, kind: &str) -> Value {
        loop {
            let message = (self.next().await).unwrap_or_else(|| panic!("closed before `{kind}`"));
            if message["type"] == kind {
                return message;
            }
        }
    }

    /// The first picture of the table that `wanted` recognizes.
    async fn sees(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let table = self.hears("table").await;
            if wanted(&table) {
                return table;
            }
        }
    }

    async fn is_closed(&mut self) -> bool {
        while self.next().await.is_some() {}
        true
    }
}

fn seats(count: usize) -> impl Fn(&Value) -> bool {
    move |table| {
        table["seats"]
            .as_array()
            .is_some_and(|seats| seats.len() == count)
    }
}

fn playing(table: &Value) -> bool {
    table["stage"] == "playing"
}

/// Ann and Bob in the middle of a game, each with the picture they see.
async fn game(server: &Server) -> [(Page, String, Value); 2] {
    let (mut ann, ann_key) = Page::enter(server, "1:Ann").await;
    let (mut bob, bob_key) = Page::enter(server, "2:Bob").await;
    ann.sees(seats(2)).await;
    ann.say(json!({"type": "start"})).await;
    let ann_sees = ann.sees(playing).await;
    let bob_sees = bob.sees(playing).await;
    [(ann, ann_key, ann_sees), (bob, bob_key, bob_sees)]
}

fn cards(table: &Value) -> Vec<u64> {
    (table["hand"].as_array().unwrap().iter())
        .map(|card| card["id"].as_u64().unwrap())
        .collect()
}

#[tokio::test]
async fn two_people_play_and_each_sees_only_their_own_hand() {
    let (server, bot, _games) = server().await;
    let [(ann, _, ann_sees), (bob, _, bob_sees)] = game(&server).await;
    assert_eq!((&ann_sees["you"], &bob_sees["you"]), (&json!(1), &json!(2)));
    let (hers, his) = (cards(&ann_sees), cards(&bob_sees));
    assert_eq!((hers.len(), his.len()), (7, 7));
    assert!(hers.iter().all(|card| !his.contains(card)));

    let (mut first, mut second, step) = if ann_sees["turn"] == 1 {
        (ann, bob, ann_sees["step"].clone())
    } else {
        (bob, ann, bob_sees["step"].clone())
    };
    second.say(json!({"type": "draw", "step": step})).await;
    assert_eq!(second.hears("nope").await["reason"], "not_your_turn");
    first.say(json!({"type": "draw", "step": step})).await;
    let seen = first
        .sees(|table| table["events"][0]["what"] == "drew")
        .await;
    assert_eq!(cards(&seen).len(), 8);
    let seen = second
        .sees(|table| table["events"][0]["what"] == "drew")
        .await;
    assert_eq!(cards(&seen).len(), 7);

    let both = |players: &Vec<String>| players.len() == 2;
    bot.heard(|stage| matches!(stage, Stage::Waiting { players } if both(players)))
        .await;
    bot.heard(|stage| matches!(stage, Stage::Playing { players } if both(players)))
        .await;
}

#[tokio::test]
async fn every_refusal_reaches_the_page() {
    let (server, bot, _games) = server().await;
    for reason in ["expired", "unknown_table", "not_a_member", "not_served"] {
        let mut page = Page::open(&server).await;
        page.say(json!({"type": "enter", "code": CODE, "init_data": reason}))
            .await;
        assert_eq!(page.hears("refused").await["reason"], reason);
        assert!(page.is_closed().await);
    }
    // What cannot be a code is not worth a question to the bot.
    let asked = bot.state.lock().unwrap().asked;
    let mut page = Page::open(&server).await;
    page.say(json!({"type": "enter", "code": "../../bot", "init_data": "1:Ann"}))
        .await;
    assert_eq!(page.hears("refused").await["reason"], "unknown_table");
    assert_eq!(bot.state.lock().unwrap().asked, asked);
}

#[tokio::test]
async fn a_page_comes_back_with_its_key_while_the_bot_is_down() {
    let (server, bot, _games) = server().await;
    let [(ann, key, before), _bob] = game(&server).await;
    drop(ann);
    bot.set_up(false);

    let mut ann = Page::open(&server).await;
    ann.say(json!({"type": "back", "code": CODE, "key": key}))
        .await;
    assert_eq!(ann.hears("welcome").await["you"], 1);
    assert_eq!(cards(&ann.sees(playing).await), cards(&before));

    let mut stranger = Page::open(&server).await;
    stranger
        .say(json!({"type": "back", "code": CODE, "key": "0".repeat(32)}))
        .await;
    assert_eq!(stranger.hears("refused").await["reason"], "unknown_table");

    // A page opened anew waits for the bot.
    let mut cat = Page::open(&server).await;
    cat.say(json!({"type": "enter", "code": CODE, "init_data": "3:Cat"}))
        .await;
    assert_eq!(cat.next().await.unwrap()["type"], "wait");
    bot.set_up(true);
    assert_eq!(cat.hears("welcome").await["you"], 3);
    assert_eq!(cat.sees(playing).await["playing"], false);
}

#[tokio::test]
async fn a_server_started_again_goes_on_with_the_game() {
    let (server, bot, games) = server().await;
    let [(mut ann, key, before), _bob] = game(&server).await;
    server.stop().await;
    assert!(ann.is_closed().await);
    // A file nobody can read does not keep the others from being played.
    std::fs::write(games.path().join("BBBBBBBBBBBBBBBBBBBBBB.json"), "{").unwrap();

    let server = Server::start(&bot, games.path()).await;
    let mut ann = Page::open(&server).await;
    ann.say(json!({"type": "back", "code": CODE, "key": key}))
        .await;
    let after = ann.sees(playing).await;
    assert_eq!(cards(&after), cards(&before));
    assert_eq!(after["step"], before["step"]);
    assert!(after["left_ms"].as_u64().unwrap() > 55_000);
}

#[tokio::test]
async fn everybody_at_the_table_hears_the_chat() {
    let (server, _bot, _games) = server().await;
    let (mut ann, _) = Page::enter(&server, "1:Ann").await;
    // Nobody has said anything yet, and the page is told so right away.
    let nothing = json!({"type": "chat", "all": true, "lines": []});
    assert_eq!(ann.next().await.unwrap(), nothing);
    let (mut bob, _) = Page::enter(&server, "2:Bob").await;
    ann.sees(seats(2)).await;
    ann.say(json!({"type": "say", "text": "  Ну\nщо, "})).await;
    let first = json!({"id": 1, "name": "Ann", "text": "Ну що,"});
    let news = json!({"type": "chat", "all": false, "lines": [first]});
    // The one who said it hears it as well.
    assert_eq!(ann.hears("chat").await, news);
    assert_eq!(bob.hears("chat").await, nothing);
    assert_eq!(bob.hears("chat").await, news);

    // In the middle of a game as well, and from those who only watch.
    ann.say(json!({"type": "start"})).await;
    let (mut cat, _) = Page::enter(&server, "3:Cat").await;
    assert_eq!(cat.hears("chat").await["lines"], json!([first]));
    assert_eq!(cat.sees(playing).await["playing"], false);
    cat.say(json!({"type": "say", "text": "почали?"})).await;
    let second = json!({"id": 3, "name": "Cat", "text": "почали?"});
    for page in [&mut ann, &mut bob, &mut cat] {
        assert_eq!(page.hears("chat").await["lines"], json!([second]));
    }
    let (mut dan, _) = Page::enter(&server, "4:Dan").await;
    let kept = dan.hears("chat").await;
    assert_eq!(
        (&kept["all"], &kept["lines"]),
        (&json!(true), &json!([first, second]))
    );
}

#[tokio::test]
async fn who_says_too_much_is_told_so_on_every_page_of_theirs() {
    let (server, _bot, _games) = server().await;
    let (mut one, _) = Page::enter(&server, "1:Ann").await;
    let (mut other, _) = Page::enter(&server, "1:Ann").await;
    one.say(json!({"type": "say", "text": " \n "})).await;
    for turn in 0..5 {
        let page = if turn % 2 == 0 { &mut one } else { &mut other };
        page.say(json!({"type": "say", "text": "hey"})).await;
    }
    for page in [&mut one, &mut other] {
        for _ in 0..5 {
            while page.hears("chat").await["all"] == true {}
        }
    }
    for page in [&mut other, &mut one] {
        page.say(json!({"type": "say", "text": "hey"})).await;
        assert_eq!(page.hears("nope").await["reason"], "too_fast");
    }
    let (mut bob, _) = Page::enter(&server, "2:Bob").await;
    let kept = bob.hears("chat").await["lines"].clone();
    assert_eq!(kept.as_array().unwrap().len(), 5);
    bob.say(json!({"type": "say", "text": "hey"})).await;
    assert_eq!(bob.hears("chat").await["lines"][0]["id"], 2);
}

#[tokio::test]
async fn the_history_is_saved_with_the_game_and_the_chat_is_not() {
    let (server, bot, games) = server().await;
    let [(mut ann, ann_key, ann_sees), (mut bob, _, _)] = game(&server).await;
    let file = games.path().join(format!("{CODE}.json"));
    let first = if ann_sees["turn"] == 1 {
        &mut ann
    } else {
        &mut bob
    };
    first
        .say(json!({"type": "draw", "step": ann_sees["step"]}))
        .await;
    let drew = |table: &Value| table["events"][0]["what"] == "drew";
    let moment = ann.sees(drew).await["moment"].clone();
    bob.sees(drew).await;

    // Neither the chat nor the history is news about the game: the file is
    // left alone, and nobody is shown the table.
    let written = || std::fs::metadata(&file).unwrap().modified().unwrap();
    let before = written();
    bob.say(json!({"type": "say", "text": "таємниця"})).await;
    for page in [&mut ann, &mut bob] {
        let told = page.next().await.unwrap();
        assert_eq!(
            (&told["type"], &told["all"]),
            (&json!("chat"), &json!(false))
        );
    }
    ann.say(json!({"type": "history"})).await;
    let history = ann.next().await.unwrap();
    let drew = json!({"what": "drew", "player": ann_sees["turn"], "count": 1});
    assert_eq!(
        history,
        json!({"type": "history", "round": 1, "entries": [drew]})
    );
    ann.say(json!({"type": "history"})).await;
    assert_eq!(ann.next().await.unwrap(), history);
    assert_eq!(written(), before);

    // The next save, after somebody comes in, holds no chat either.
    let (mut cat, _) = Page::enter(&server, "3:Cat").await;
    assert_eq!(cat.sees(playing).await["moment"], moment);
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.contains("Cat") && !saved.contains("таємниця"));
    server.stop().await;

    let server = Server::start(&bot, games.path()).await;
    let mut ann = Page::open(&server).await;
    ann.say(json!({"type": "back", "code": CODE, "key": ann_key}))
        .await;
    assert_eq!(ann.hears("chat").await["lines"], json!([]));
    ann.say(json!({"type": "history"})).await;
    assert_eq!(ann.hears("history").await, history);
}

#[tokio::test]
async fn a_failed_report_is_repeated_with_the_latest_state() {
    let (server, bot, _games) = server().await;
    let (mut ann, _) = Page::enter(&server, "1:Ann").await;
    bot.heard(|stage| matches!(stage, Stage::Waiting { .. }))
        .await;
    let (_bob, _) = Page::enter(&server, "2:Bob").await;
    bot.heard(|stage| matches!(stage, Stage::Waiting { players } if players.len() == 2))
        .await;

    bot.set_up(false);
    ann.sees(seats(2)).await;
    ann.say(json!({"type": "leave"})).await;
    ann.sees(seats(1)).await;
    ann.say(json!({"type": "sit"})).await;
    ann.sees(seats(2)).await;
    ann.say(json!({"type": "leave"})).await;
    ann.sees(seats(1)).await;
    let told = bot.stages().len();
    bot.set_up(true);
    bot.heard(|stage| {
        *stage
            == Stage::Waiting {
                players: vec!["Bob".to_owned()],
            }
    })
    .await;
    assert_eq!(bot.stages().len(), told + 1);
}

#[tokio::test]
async fn a_table_the_bot_no_longer_wants_is_closed() {
    let (server, bot, games) = server().await;
    let [(mut ann, key, _), _bob] = game(&server).await;
    bot.state.lock().unwrap().wants_tables = false;
    ann.say(json!({"type": "leave"})).await;
    ann.hears("closed").await;
    assert!(ann.is_closed().await);

    let mut ann = Page::open(&server).await;
    ann.say(json!({"type": "back", "code": CODE, "key": key}))
        .await;
    assert_eq!(ann.hears("refused").await["reason"], "unknown_table");
    assert_eq!(std::fs::read_dir(games.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn a_page_of_another_site_is_refused() {
    let (server, _bot, _games) = server().await;
    for origin in ["https://example.com", "null", "http://127.0.0.1:1"] {
        assert!(Page::open_from(&server, origin).await.is_err(), "{origin}");
    }
}

#[tokio::test]
async fn a_connection_that_misbehaves_is_ended() {
    let (server, _bot, _games) = server().await;
    let mut silent = Page::open(&server).await;
    assert!(silent.is_closed().await);

    let mut confused = Page::open(&server).await;
    confused.say(json!({"type": "draw", "step": 1})).await;
    assert!(confused.is_closed().await);

    let (mut long, _) = Page::enter(&server, "1:Ann").await;
    long.say(json!({"type": "uno", "more": "x".repeat(2048)}))
        .await;
    assert!(long.is_closed().await);

    let (mut flood, _) = Page::enter(&server, "2:Bob").await;
    for _ in 0..21 {
        // The server may hang up before the last of them.
        let _ = (flood.0.send(Message::text(r#"{"type":"uno"}"#))).await;
    }
    assert!(flood.is_closed().await);

    let (mut patient, _) = Page::enter(&server, "3:Cat").await;
    for _ in 0..15 {
        patient.say(json!({"type": "uno"})).await;
        assert_eq!(patient.hears("nope").await["reason"], "no_game");
    }
}

#[tokio::test]
async fn the_fourth_page_of_a_person_closes_their_first() {
    let (server, _bot, _games) = server().await;
    let (mut first, _) = Page::enter(&server, "1:Ann").await;
    let (mut second, _) = Page::enter(&server, "1:Ann").await;
    let (_third, _) = Page::enter(&server, "1:Ann").await;
    let (_bob, _) = Page::enter(&server, "2:Bob").await;
    first.sees(seats(2)).await;

    let (_fourth, _) = Page::enter(&server, "1:Ann").await;
    first.hears("replaced").await;
    assert!(first.is_closed().await);
    second.say(json!({"type": "start"})).await;
    assert_eq!(second.sees(playing).await["you"], 1);
}

#[tokio::test]
async fn the_page_comes_with_a_content_policy() {
    let (server, _bot, _games) = server().await;
    let page = server.get("/").await;
    assert_eq!(page.status(), 200);
    assert_eq!(page.headers()["content-type"], "text/html; charset=utf-8");
    let policy = page.headers()["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("default-src 'none'"), "{policy}");
    assert!(
        policy.contains("script-src 'self' https://telegram.org;"),
        "{policy}"
    );
    assert!(
        policy.contains("frame-ancestors https://web.telegram.org"),
        "{policy}"
    );
    assert!(!policy.contains("unsafe"), "{policy}");
    assert_eq!(page.headers()["x-content-type-options"], "nosniff");

    let etag = page.headers()["etag"].to_str().unwrap().to_owned();
    // Everything the page names is there, and of the right kind.
    let html = page.text().await.unwrap();
    let kinds = [
        ("style.css", "text/css; charset=utf-8"),
        ("app.js", "text/javascript; charset=utf-8"),
        ("cards.js", "text/javascript; charset=utf-8"),
        ("net.js", "text/javascript; charset=utf-8"),
        ("text.js", "text/javascript; charset=utf-8"),
        ("unbounded.woff2", "font/woff2"),
    ];
    let mut known = html;
    for (name, kind) in kinds {
        let file = server.get(&format!("/{name}")).await;
        assert_eq!(
            (file.status().as_u16(), &file.headers()["content-type"]),
            (200, &kind.parse().unwrap())
        );
        assert!(known.contains(name), "nothing uses {name}");
        if kind.starts_with("text/javascript") {
            known += &file.text().await.unwrap();
        }
    }

    // A page the browser has already is not sent again.
    let again = reqwest::Client::new()
        .get(format!("http://{}/", server.address))
        .header("if-none-match", etag)
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 304);

    assert_eq!(server.get("/health").await.status(), 200);
    for missing in ["/nothing", "/../Cargo.toml", "/ws"] {
        assert!(
            server.get(missing).await.status().is_client_error(),
            "{missing}"
        );
    }
}

/// The unit gives the server 64 MB, and nobody has to say who they are to
/// open a connection.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn silent_connections_take_little_memory() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const SILENT: usize = 300;
    fn memory_kb() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        (line.unwrap().split_whitespace().nth(1).unwrap())
            .parse()
            .unwrap()
    }

    let games = tempfile::tempdir().unwrap();
    let bot = Bot::start().await;
    let server = Server::start_waiting(&bot, games.path(), PATIENCE).await;
    let before = memory_kb();
    let mut connections = Vec::new();
    for _ in 0..SILENT {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        let hello = format!(
            "GET /ws HTTP/1.1\r\nHost: {0}\r\nOrigin: http://{0}\r\n\
             Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            server.address
        );
        stream.write_all(hello.as_bytes()).await.unwrap();
        let mut answer = [0; 12];
        stream.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"HTTP/1.1 101");
        connections.push(stream);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let each = memory_kb().saturating_sub(before) / SILENT;
    assert!(each < 48, "{each} KB for a connection");
}
