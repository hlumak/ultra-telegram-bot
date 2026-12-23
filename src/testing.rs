//! What the tests share: a scripted HTTP server that stands in for Telegram
//! and for the rates service, and a bot wired to it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frankenstein::types::Message;
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::app::App;
use crate::config::UnoConfig;
use crate::ears::Ears;
use crate::handlers::uno::Uno;
use crate::llm::Llm;
use crate::rates::Rates;
use crate::store::Store;
use crate::telegram::Bot;

/// What the rates service sends, cut down to a few currencies and with round
/// numbers: one dollar is 40 hryvnias, 0.8 euros, half a pound and 4 zlotys.
pub const RATES: &str = r#"{"data":{"currency":"USD","rates":{"AED":"3.6725","BTC":"0.00002",
    "ETH":"0.0005","EUR":"0.8","GBP":"0.5","PLN":"4","TON":"1.25","UAH":"40","USD":"1.0",
    "USDT":"1.0008","ZWL":"322"}}}"#;
/// The rates service on a bad day.
pub const DOWN: (u16, &str) = (500, r#"{"errors":[{"id":"internal_server_error"}]}"#);

/// Telegram's answer to a message sent.
pub const SENT: (u16, &str) = (
    200,
    r#"{"ok":true,"result":{"message_id":9,"date":0,"chat":{"id":5,"type":"private"}}}"#,
);
/// Telegram's answer to a request that only succeeds or fails.
pub const DONE: (u16, &str) = (200, r#"{"ok":true,"result":true}"#);

/// The model's answer "Шо треба?", as the Messages API words it.
pub const ANSWER: (u16, &str) = (
    200,
    r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude-haiku-5-5",
        "content":[{"type":"thinking","thinking":"","signature":"s"},
                   {"type":"text","text":"Шо треба?"}],
        "stop_reason":"end_turn","usage":{"input_tokens":9,"output_tokens":5}}"#,
);

/// The owner of the bot that `app_with_admin` makes.
pub const ADMIN: u64 = 42;

/// What a server that was left alone has received.
pub const NOTHING: [&str; 0] = [];

/// A bot named `@multi_bot` that talks to `telegram` and reads rates from
/// `rates`, with an empty database. The directory holds the database: keep it.
pub async fn app(telegram: &Server, rates: &Server) -> (App, TempDir) {
    app_owned_by(None, telegram, rates).await
}

/// The same bot, owned by the user `ADMIN`: it serves only whom the owner allowed.
pub async fn app_with_admin(telegram: &Server, rates: &Server) -> (App, TempDir) {
    app_owned_by(Some(ADMIN), telegram, rates).await
}

/// The bot of `app` with Трохим in it, who speaks through the model at `llm`.
pub async fn app_that_talks(telegram: &Server, rates: &Server, llm: &Server) -> (App, TempDir) {
    let (app, dir) = app(telegram, rates).await;
    let llm = Llm::new(
        app.bot.http(),
        llm.url.clone(),
        "sk-test".to_owned(),
        "claude-haiku-5-5".to_owned(),
    );
    (app.talking_through(Some(llm)), dir)
}

/// The bot of `app_that_talks` whose Трохим hears speech through the service at `stt`.
pub async fn app_that_hears(
    telegram: &Server,
    rates: &Server,
    llm: &Server,
    stt: &Server,
) -> (App, TempDir) {
    let (app, dir) = app_that_talks(telegram, rates, llm).await;
    let ears = Ears::new(
        app.bot.http(),
        stt.url.clone(),
        "gsk-test".to_owned(),
        "whisper-large-v3".to_owned(),
    );
    (app.hearing_through(Some(ears)), dir)
}

/// What the bot of `app_with_uno` and its web server know each other by.
pub const UNO_SECRET: &str = "0123456789abcdef0123456789abcdef";

/// The bot of `app` with the game of UNO in it, served by the web server
/// `web`. It is quicker to change a message than the real one.
pub async fn app_with_uno(telegram: &Server, web: &Server) -> (Arc<App>, TempDir) {
    let (app, dir) = app(telegram, web).await;
    let config = UnoConfig {
        app: "uno".to_owned(),
        secret: UNO_SECRET.to_owned(),
        bot_address: "127.0.0.1:0".parse().unwrap(),
        web_address: web.url["http://".len()..].parse().unwrap(),
    };
    let uno = Uno::new(&config, "1:test").hurried(Duration::from_millis(100));
    (Arc::new(app.playing_uno(Some(uno))), dir)
}

async fn app_owned_by(admin: Option<u64>, telegram: &Server, rates: &Server) -> (App, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("bot.db")).await.unwrap();
    let bot = Bot::new(format!("{}/bot1:test", telegram.url));
    let rates = Rates::new(bot.http(), format!("{}/rates", rates.url));
    let app = App::new(bot, 1, "multi_bot".to_owned(), store, None, None, rates).owned_by(admin);
    (app, dir)
}

/// A message with `text`, sent by user 5 to the supergroup -100.
pub fn group_message(text: &str) -> Message {
    message(r#"{"id":-100,"type":"supergroup","title":"Group"}"#, text)
}

/// A message with `text`, sent by user 5 to the bot privately.
pub fn private_message(text: &str) -> Message {
    message(r#"{"id":5,"type":"private","first_name":"Ann"}"#, text)
}

/// A message with `text`, sent by the user `user_id` to the bot privately.
pub fn private_message_from(user_id: u64, text: &str) -> Message {
    let text = Value::from(text);
    serde_json::from_str(&format!(
        r#"{{"message_id":7,"date":1700000000,
            "chat":{{"id":{user_id},"type":"private","first_name":"Ann"}},
            "from":{{"id":{user_id},"is_bot":false,"first_name":"Ann"}},"text":{text}}}"#
    ))
    .unwrap()
}

/// A message with `text`, sent by user 5 to the supergroup -100 in reply to
/// the message `replied`, given as Telegram describes it.
pub fn group_reply(text: &str, replied: &str) -> Message {
    let text = Value::from(text);
    serde_json::from_str(&format!(
        r#"{{"message_id":7,"date":1700000000,
            "chat":{{"id":-100,"type":"supergroup","title":"Group"}},
            "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},"text":{text},
            "reply_to_message":{replied}}}"#
    ))
    .unwrap()
}

fn message(chat: &str, text: &str) -> Message {
    let text = Value::from(text);
    serde_json::from_str(&format!(
        r#"{{"message_id":7,"date":1700000000,"chat":{chat},
            "from":{{"id":5,"is_bot":false,"first_name":"Ann"}},"text":{text}}}"#
    ))
    .unwrap()
}

/// The Bot API method a request to Telegram calls.
pub fn method(request: &str) -> &str {
    let path = request.split(' ').nth(1).unwrap();
    path.strip_prefix("/bot1:test/").unwrap()
}

/// The JSON a request carries.
pub fn body(request: &str) -> Value {
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    serde_json::from_str(body).unwrap()
}

pub struct Server {
    /// The address of the server, without a trailing slash.
    pub url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// The requests received so far, each with its head and body.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// Starts a server that answers one request per reply, each with the given
/// status and JSON body. Once the replies run out it refuses connections.
///
/// A "sending a file…" status is the exception: it is answered without using
/// up a reply and is not kept. Whether the bot gets to send one depends on
/// how fast the work it accompanies is done, which a test cannot know.
pub async fn serve(replies: Vec<(u16, &'static str)>) -> Server {
    let bytes = |(status, reply): (u16, &str)| (status, reply.as_bytes().to_vec());
    serve_bytes(replies.into_iter().map(bytes).collect()).await
}

/// The same server for files, which are not always text.
pub async fn serve_bytes(replies: Vec<(u16, Vec<u8>)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));

    let seen = Arc::clone(&requests);
    let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
    tokio::spawn(async move {
        // Each connection is served on its own, as the real servers do: one
        // that is opened and says nothing yet does not hold up the others.
        let mut connections = JoinSet::new();
        while !replies.lock().unwrap().is_empty() {
            tokio::select! {
                accepted = listener.accept() => {
                    let (socket, _) = accepted.unwrap();
                    connections.spawn(answer(socket, Arc::clone(&replies), Arc::clone(&seen)));
                }
                Some(answered) = connections.join_next() => answered.unwrap(),
            }
        }
        drop(listener);
        while connections.join_next().await.is_some() {}
    });
    Server { url, requests }
}

/// What a server has yet to answer: a status and a body each.
type Replies = VecDeque<(u16, Vec<u8>)>;

/// Reads the request that comes through `socket` and gives it the next of the
/// `replies`. With none left the connection is closed.
async fn answer(
    mut socket: TcpStream,
    replies: Arc<Mutex<Replies>>,
    seen: Arc<Mutex<Vec<String>>>,
) {
    let request = read_request(&mut socket).await;
    let (status, reply) = if is_status(&request) {
        (DONE.0, DONE.1.as_bytes().to_vec())
    } else {
        // Taken together, so that the requests are kept in the order they are answered.
        let mut replies = replies.lock().unwrap();
        let Some(reply) = replies.pop_front() else {
            return;
        };
        seen.lock().unwrap().push(request);
        reply
    };

    let response = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n",
        reply.len()
    );
    let response = [response.into_bytes(), reply].concat();
    socket.write_all(&response).await.unwrap();
}

/// Whether the request only sets the status a chat shows while the bot works.
fn is_status(request: &str) -> bool {
    let path = request.split(' ').nth(1).unwrap_or_default();
    path.ends_with("/sendChatAction")
}

/// Reads one request to its end: the head and as much body as it announces.
async fn read_request(socket: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut buffer = vec![0; 16 * 1024];
    loop {
        let read = socket.read(&mut buffer).await.unwrap();
        assert_ne!(read, 0, "the request ended early");
        request.extend_from_slice(&buffer[..read]);

        let text = String::from_utf8_lossy(&request);
        let Some(head_end) = text.find("\r\n\r\n") else {
            continue;
        };
        let length: usize = text[..head_end]
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
            .unwrap_or(0);
        if request.len() >= head_end + 4 + length {
            return text.into_owned();
        }
    }
}
