//! The Bot API client and small helpers over it.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use frankenstein::methods::{GetFileParams, SendChatActionParams, SendMessageParams};
use frankenstein::types::{
    ChatAction, ChatType, InlineKeyboardButton, InlineKeyboardMarkup, LinkPreviewOptions, Message,
    MessageEntity, ReplyMarkup, ReplyParameters,
};
use frankenstein::{AsyncTelegramApi, Error, ParseMode};
use reqwest::multipart::{Form, Part};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::io::ReaderStream;
use tracing::debug;

/// How much of a file is read and sent at a time. Every piece costs a trip to
/// a helper thread, so small pieces make an upload needlessly expensive.
const UPLOAD_CHUNK: usize = 256 * 1024;

/// The Bot API client: frankenstein's own, except for how it uploads files.
///
/// Theirs streams a file 4 KB at a time and without announcing its size; this
/// one sends large pieces and says up front how much is coming, which takes a
/// fraction of the processor time (see `bench/bench.py`).
#[derive(Clone)]
pub struct Bot(frankenstein::client_reqwest::Bot);

impl Bot {
    /// A client for the API at `api_url`, which ends with the bot's token.
    pub fn new(api_url: String) -> Self {
        Self(frankenstein::client_reqwest::Bot::new_url(api_url))
    }

    /// The HTTP client underneath, for the bot's other requests: sharing it
    /// spares the memory of a second one.
    pub fn http(&self) -> reqwest::Client {
        self.0.client.clone()
    }

    /// Where to download a file from, given the path `getFile` reports for it.
    pub fn file_url(&self, file_path: &str) -> String {
        // The API lives at `<server>/bot<token>`, the files at `<server>/file/bot<token>`.
        match self.0.api_url.rsplit_once("/bot") {
            Some((server, token)) => format!("{server}/file/bot{token}/{file_path}"),
            None => format!("{}/{file_path}", self.0.api_url),
        }
    }
}

#[async_trait]
impl AsyncTelegramApi for Bot {
    type Error = Error;

    async fn request<Params, Output>(
        &self,
        method: &str,
        params: Option<Params>,
    ) -> Result<Output, Error>
    where
        Params: Serialize + std::fmt::Debug + Send,
        Output: DeserializeOwned,
    {
        self.0.request(method, params).await
    }

    async fn request_with_form_data<Params, Output>(
        &self,
        method: &str,
        params: Params,
        files: Vec<(&str, PathBuf)>,
    ) -> Result<Output, Error>
    where
        Params: Serialize + std::fmt::Debug + Send,
        Output: DeserializeOwned,
    {
        let fields = match serde_json::to_value(&params) {
            Ok(Value::Object(fields)) => fields,
            Ok(_) => serde_json::Map::new(),
            Err(source) => {
                let input = format!("{params:?}");
                return Err(Error::JsonEncode { source, input });
            }
        };

        let mut form = Form::new();
        for (name, value) in fields {
            // A file's own field only names the attachment, which follows below.
            if files.iter().any(|(file, _)| *file == name) {
                continue;
            }
            form = match value {
                Value::String(text) => form.text(name, text),
                other => form.text(name, other.to_string()),
            };
        }
        for (name, path) in files {
            let file = tokio::fs::File::open(&path)
                .await
                .map_err(Error::ReadFile)?;
            let length = file.metadata().await.map_err(Error::ReadFile)?.len();
            let file_name = path
                .file_name()
                .map_or_default(|name| name.to_string_lossy().into_owned());
            let body = reqwest::Body::wrap_stream(ReaderStream::with_capacity(file, UPLOAD_CHUNK));
            let part = Part::stream_with_length(body, length).file_name(file_name);
            form = form.part(name.to_owned(), part);
        }

        let url = format!("{}/{method}", self.0.api_url);
        let response = self.0.client.post(url).multipart(form).send().await?;
        let succeeded = response.status().is_success();
        let body = response.text().await?;
        let outcome = if succeeded {
            serde_json::from_str(&body).map(Ok)
        } else {
            serde_json::from_str(&body).map(|refusal| Err(Error::Api(refusal)))
        };
        outcome.map_err(|source| Error::JsonDecode {
            source,
            input: body,
        })?
    }
}

/// Where an answer goes: a chat and, in forum groups, the topic inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub chat_id: i64,
    pub thread_id: Option<i32>,
}

impl Target {
    /// The place `message` was sent in.
    pub fn of(message: &Message) -> Self {
        Self {
            chat_id: message.chat.id,
            thread_id: message
                .message_thread_id
                .filter(|_| message.is_topic_message == Some(true)),
        }
    }

    pub fn chat(chat_id: i64) -> Self {
        Self {
            chat_id,
            thread_id: None,
        }
    }
}

pub fn is_group(message: &Message) -> bool {
    matches!(
        message.chat.type_field,
        ChatType::Group | ChatType::Supergroup
    )
}

pub fn is_private(message: &Message) -> bool {
    message.chat.type_field == ChatType::Private
}

pub async fn send_text(bot: &Bot, target: Target, text: &str) -> Result<(), Error> {
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(text)
        .build();
    bot.send_message(&params).await.map(drop)
}

/// Sends `html` with Telegram's HTML formatting and without a link preview.
pub async fn send_html(bot: &Bot, target: Target, html: &str) -> Result<(), Error> {
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(html)
        .parse_mode(ParseMode::Html)
        .link_preview_options(LinkPreviewOptions::builder().is_disabled(true).build())
        .build();
    bot.send_message(&params).await.map(drop)
}

/// Sends `text` as a reply to `message`.
pub async fn reply_text(bot: &Bot, message: &Message, text: &str) -> Result<(), Error> {
    let target = Target::of(message);
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(text)
        .reply_parameters(reply_to(message))
        .build();
    bot.send_message(&params).await.map(drop)
}

/// Sends `text` as a reply to `message`, exactly as written but for the
/// `entities` that format parts of it, and without a link preview. Returns
/// the id of the message sent.
pub async fn reply_plain(
    bot: &Bot,
    message: &Message,
    text: &str,
    entities: Vec<MessageEntity>,
) -> Result<i32, Error> {
    let target = Target::of(message);
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(text)
        .maybe_entities((!entities.is_empty()).then_some(entities))
        .link_preview_options(LinkPreviewOptions::builder().is_disabled(true).build())
        .reply_parameters(reply_to(message))
        .build();
    let sent = bot.send_message(&params).await?;
    Ok(sent.result.message_id)
}

/// Sends `html` as a reply to `message`, with Telegram's HTML formatting.
pub async fn reply_html(bot: &Bot, message: &Message, html: &str) -> Result<(), Error> {
    let target = Target::of(message);
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(html)
        .parse_mode(ParseMode::Html)
        .link_preview_options(LinkPreviewOptions::builder().is_disabled(true).build())
        .reply_parameters(reply_to(message))
        .build();
    bot.send_message(&params).await.map(drop)
}

/// Runs `work` while the chat shows a status such as "sending a video…".
/// Telegram clears the status after a few seconds, so it is sent again until
/// the work is done.
pub async fn with_chat_action<T>(
    bot: &Bot,
    target: Target,
    action: ChatAction,
    work: impl Future<Output = T>,
) -> T {
    const REFRESH: Duration = Duration::from_secs(4);

    let params = SendChatActionParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .action(action)
        .build();
    let mut work = std::pin::pin!(work);
    let mut refresh = tokio::time::interval(REFRESH);

    loop {
        tokio::select! {
            output = &mut work => return output,
            _ = refresh.tick() => {
                // Only a hint for the people watching: a failure here changes nothing.
                let _ = bot.send_chat_action(&params).await;
            }
        }
    }
}

/// Replies to `message` with `text` and one button under it that opens `url`.
pub async fn reply_with_link_button(
    bot: &Bot,
    message: &Message,
    text: &str,
    button_text: &str,
    url: String,
) -> Result<(), Error> {
    let target = Target::of(message);
    let button = InlineKeyboardButton::builder()
        .text(button_text)
        .url(url)
        .build();
    let keyboard = InlineKeyboardMarkup::builder()
        .inline_keyboard(vec![vec![button]])
        .build();
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(text)
        // Answer the command itself, so it is clear whose turn it is to press the button.
        .reply_parameters(reply_to(message))
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(keyboard))
        .build();
    bot.send_message(&params).await.map(drop)
}

/// What Telegram keeps under `file_id`. `None` if it cannot be had within
/// `timeout`.
pub async fn fetch(bot: &Bot, file_id: &str, timeout: Duration) -> Option<Arc<[u8]>> {
    match tokio::time::timeout(timeout, download(bot, file_id)).await {
        Ok(Ok(bytes)) => return Some(bytes),
        Ok(Err(error)) => debug!(file_id, "file not fetched: {error:#}"),
        Err(_) => debug!(file_id, "file not fetched in {timeout:?}"),
    }
    None
}

/// Asks Telegram where the file is and gets it from there.
async fn download(bot: &Bot, file_id: &str) -> Result<Arc<[u8]>> {
    let params = GetFileParams::builder().file_id(file_id).build();
    let file = bot.get_file(&params).await?.result;
    let path = file
        .file_path
        .context("Telegram does not say where it is")?;
    let content = async {
        let response = bot.http().get(bot.file_url(&path)).send().await?;
        response.error_for_status()?.bytes().await
    };
    // The address holds the token of the bot, and the error goes to the log.
    let content = content.await.map_err(reqwest::Error::without_url)?;
    Ok(Arc::from(&content[..]))
}

/// Reply parameters that quote `message`, or fall back to a plain message if it is gone.
pub fn reply_to(message: &Message) -> ReplyParameters {
    ReplyParameters::builder()
        .message_id(message.message_id)
        .allow_sending_without_reply(true)
        .build()
}

/// A link that opens the private chat with the bot, where Telegram shows the
/// Start button; pressing it sends the bot `/start <parameter>`.
pub fn start_link(bot_username: &str, parameter: &str) -> String {
    format!("https://t.me/{bot_username}?start={parameter}")
}

/// True when Telegram refused because the user has not started (or has blocked) the bot.
pub fn is_forbidden(error: &Error) -> bool {
    matches!(error, Error::Api(response) if response.error_code == 403)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use frankenstein::AsyncTelegramApi;
    use frankenstein::methods::SendVideoParams;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tracing::Level;

    use super::{Bot, UPLOAD_CHUNK, fetch, is_forbidden, start_link};
    use crate::testing::{body, serve};

    const FILE: (u16, &str) = (
        200,
        r#"{"ok":true,"result":{"file_id":"cat","file_unique_id":"c","file_path":"photos/cat.jpg"}}"#,
    );
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Where the log goes for the test to read it.
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Log {
        fn write(&mut self, line: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(line);
            Ok(line.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Log {
        /// What was logged so far.
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    /// A Bot API that answers one request with `status` and `reply`, and
    /// hands back what it was sent.
    async fn api(status: u16, reply: &'static str) -> (Bot, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bot = Bot::new(format!(
            "http://{}/bot1:test",
            listener.local_addr().unwrap()
        ));

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut buffer = [0; 16 * 1024];
                let read = socket.read(&mut buffer).await.unwrap();
                assert_ne!(read, 0, "the request ended early");
                request.extend_from_slice(&buffer[..read]);

                let Some(head_end) = position(&request, b"\r\n\r\n") else {
                    continue;
                };
                let head = String::from_utf8_lossy(&request[..head_end]).to_ascii_lowercase();
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .expect("the request must say how long it is")
                    .trim()
                    .parse()
                    .unwrap();
                if request.len() >= head_end + 4 + length {
                    break;
                }
            }

            let response = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            request
        });
        (bot, server)
    }

    fn position(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    #[tokio::test]
    async fn a_file_is_uploaded_whole_with_its_size_said_up_front() {
        const SENT: &str =
            r#"{"ok":true,"result":{"message_id":9,"date":0,"chat":{"id":5,"type":"private"}}}"#;
        let (bot, server) = api(200, SENT).await;

        // Several pieces long, and not a whole number of them.
        let content: Vec<u8> = (0..=250).cycle().take(UPLOAD_CHUNK * 2 + 123).collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, &content).unwrap();

        let params = SendVideoParams::builder()
            .chat_id(5)
            .video(path)
            .duration(7)
            .build();
        let message = bot.send_video(&params).await.unwrap().result;
        assert_eq!(message.message_id, 9);

        let request = server.await.unwrap();
        assert!(
            position(&request, &content).is_some(),
            "the file arrives intact"
        );
        for field in [
            &b"name=\"video\"; filename=\"clip.mp4\""[..],
            b"name=\"chat_id\"\r\n\r\n5\r\n",
            b"name=\"duration\"\r\n\r\n7\r\n",
        ] {
            let field_text = String::from_utf8_lossy(field);
            assert!(position(&request, field).is_some(), "{field_text}");
        }
    }

    #[tokio::test]
    async fn a_refused_upload_is_an_api_error() {
        const REFUSED: &str = r#"{"ok":false,"error_code":403,"description":"Forbidden: bot was blocked by the user"}"#;
        let (bot, server) = api(403, REFUSED).await;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, b"video").unwrap();

        let params = SendVideoParams::builder().chat_id(5).video(path).build();
        let error = bot.send_video(&params).await.unwrap_err();
        assert!(is_forbidden(&error), "{error}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_file_is_fetched_from_where_telegram_says_it_is() {
        let telegram = serve(vec![FILE, (200, "a cat")]).await;
        let bot = Bot::new(format!("{}/bot1:test", telegram.url));

        let cat = fetch(&bot, "cat", PATIENCE).await;

        assert_eq!(cat.as_deref(), Some(&b"a cat"[..]));
        let requests = telegram.requests();
        assert!(requests[0].starts_with("POST /bot1:test/getFile HTTP/1.1\r\n"));
        assert_eq!(body(&requests[0])["file_id"], "cat");
        assert!(requests[1].starts_with("GET /file/bot1:test/photos/cat.jpg HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_fetched_is_logged_without_the_token_of_the_bot() {
        const REFUSED: (u16, &str) = (
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: file is too big"}"#,
        );
        const GONE: (u16, &str) = (404, "no such file");

        // Refused by the API, gone from the server, and nobody there: first
        // for the file itself, then for the question where it is.
        for replies in [vec![REFUSED], vec![FILE, GONE], vec![FILE], vec![]] {
            let log = Log::default();
            let writer = log.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(Level::DEBUG)
                .with_writer(move || writer.clone())
                .finish();
            let _guard = tracing::subscriber::set_default(subscriber);
            let telegram = serve(replies.clone()).await;
            let bot = Bot::new(format!("{}/bot1:test", telegram.url));

            assert_eq!(fetch(&bot, "cat", PATIENCE).await, None);

            let ours: Vec<String> = (log.text().lines())
                .filter(|line| line.contains("file not fetched"))
                .map(ToOwned::to_owned)
                .collect();
            assert_eq!(ours.len(), 1, "{replies:?}: {}", log.text());
            assert!(!ours[0].contains("1:test"), "{}", ours[0]);
        }
    }

    #[tokio::test]
    async fn a_file_that_does_not_come_in_time_is_given_up_on() {
        // Takes the connection and says nothing.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bot = Bot::new(format!(
            "http://{}/bot1:test",
            listener.local_addr().unwrap()
        ));

        let fetched = fetch(&bot, "cat", Duration::from_millis(50));
        let fetched = tokio::time::timeout(PATIENCE, fetched).await;

        assert_eq!(fetched, Ok(None));
    }

    #[test]
    fn start_link_opens_the_bot_with_a_parameter() {
        assert_eq!(
            start_link("multi_bot", "set_tag_msg"),
            "https://t.me/multi_bot?start=set_tag_msg"
        );
    }
}
