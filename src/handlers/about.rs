//! `/about` (and `/start` in a private chat): what the bot can do.

use anyhow::Result;
use frankenstein::types::Message;

use crate::app::App;
use crate::telegram::{Target, send_html};
use crate::texts;

pub async fn send(app: &App, message: &Message) -> Result<()> {
    send_html(&app.bot, Target::of(message), texts::ABOUT).await?;
    Ok(())
}
