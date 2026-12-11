//! `/rmkb`: removes a reply keyboard that some bot left under the message box.
//!
//! A reply keyboard belongs to the chat, not to the bot that sent it, so any bot
//! can take it away by sending a message that carries `ReplyKeyboardRemove`.

use anyhow::Result;
use frankenstein::AsyncTelegramApi;
use frankenstein::methods::SendMessageParams;
use frankenstein::types::{Message, ReplyKeyboardRemove, ReplyMarkup};
use tracing::info;

use crate::app::App;
use crate::telegram::Target;
use crate::texts;

pub async fn remove(app: &App, message: &Message) -> Result<()> {
    let target = Target::of(message);
    // Not `selective`, so the keyboard disappears for everyone in the chat.
    let markup = ReplyKeyboardRemove::builder().remove_keyboard(true).build();

    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(texts::KEYBOARD_REMOVED)
        .disable_notification(true)
        .reply_markup(ReplyMarkup::ReplyKeyboardRemove(markup))
        .build();
    app.bot.send_message(&params).await?;

    info!(chat = target.chat_id, "removed the keyboard");
    Ok(())
}
