//! Small helpers over the Bot API client.

use frankenstein::client_reqwest::Bot;
use std::future::Future;
use std::time::Duration;

use frankenstein::methods::{SendChatActionParams, SendMessageParams};
use frankenstein::types::{
    ChatAction, ChatType, InlineKeyboardButton, InlineKeyboardMarkup, LinkPreviewOptions, Message,
    ReplyMarkup, ReplyParameters,
};
use frankenstein::{AsyncTelegramApi, Error, ParseMode};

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
    use super::start_link;

    #[test]
    fn start_link_opens_the_bot_with_a_parameter() {
        assert_eq!(
            start_link("multi_bot", "set_tag_msg"),
            "https://t.me/multi_bot?start=set_tag_msg"
        );
    }
}
