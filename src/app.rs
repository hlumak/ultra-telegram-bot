//! Shared state and the routing of incoming messages to handlers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use anyhow::Result;
use frankenstein::client_reqwest::Bot;
use frankenstein::types::Message;
use tracing::{debug, error};

use crate::command::Command;
use crate::downloader::Downloader;
use crate::handlers::{about, download, keyboard, tag};
use crate::media_links;
use crate::members::Members;
use crate::store::Store;
use crate::telegram::{is_group, is_private};

pub struct App {
    pub bot: Bot,
    pub bot_id: u64,
    pub bot_username: String,
    pub store: Store,
    /// `None` when `MTProto` credentials are not configured.
    pub members: Option<Members>,
    /// `None` when the download tools could not be installed.
    pub downloader: Option<Arc<Downloader>>,
    /// Users who ran `/set_tag_msg` in a group and now owe the bot a private
    /// message with the new content: user id → group chat id.
    pending_tag_setups: Mutex<HashMap<u64, i64>>,
}

impl App {
    pub fn new(
        bot: Bot,
        bot_id: u64,
        bot_username: String,
        store: Store,
        members: Option<Members>,
        downloader: Option<Arc<Downloader>>,
    ) -> Self {
        Self {
            bot,
            bot_id,
            bot_username,
            store,
            members,
            downloader,
            pending_tag_setups: Mutex::default(),
        }
    }

    /// Handles one message. Failures are logged here: nothing above can act on them.
    pub async fn handle(&self, message: Message) {
        let started = Instant::now();
        match self.route(&message).await {
            Ok(()) => debug!(
                chat = message.chat.id,
                elapsed = ?started.elapsed(),
                "message handled"
            ),
            Err(error) => error!(
                chat = message.chat.id,
                "handling a message failed: {error:#}"
            ),
        }
    }

    async fn route(&self, message: &Message) -> Result<()> {
        if self.was_just_added(message) {
            return keyboard::remove(self, message).await;
        }

        let command = message
            .text
            .as_deref()
            .and_then(|text| Command::parse(text, &self.bot_username));
        if let Some(command) = command {
            debug!(chat = message.chat.id, ?command, "command received");
        }

        match command {
            Some(Command::RemoveKeyboard) => keyboard::remove(self, message).await,
            Some(Command::About) => about::send(self, message).await,
            // `/start` is what every bot in a group hears; only answer it one-to-one.
            Some(Command::Start) if is_private(message) => tag::greet(self, message).await,
            Some(Command::TagAll { with_message }) => {
                tag::tag_all(self, message, with_message).await
            }
            Some(Command::SetTagMessage) => tag::start_setup(self, message).await,
            Some(Command::Download) => download::command(self, message).await,
            Some(Command::Start) => Ok(()),
            None => self.route_plain(message).await,
        }
    }

    /// A message that is not a command: a video link to fetch, or (privately)
    /// the content a user owes after `/set_tag_msg`.
    async fn route_plain(&self, message: &Message) -> Result<()> {
        let links = media_links::find(download::text_of(message));
        let owes_tag_message = message
            .from
            .as_ref()
            .is_some_and(|user| self.pending_tag_setups().contains_key(&user.id));

        if is_private(message) && (owes_tag_message || links.is_empty()) {
            tag::finish_setup(self, message).await
        } else if links.is_empty() {
            Ok(())
        } else {
            download::post_all(self, message, &links).await
        }
    }

    fn was_just_added(&self, message: &Message) -> bool {
        is_group(message)
            && message
                .new_chat_members
                .as_ref()
                .is_some_and(|members| members.iter().any(|user| user.id == self.bot_id))
    }

    pub fn pending_tag_setups(&self) -> MutexGuard<'_, HashMap<u64, i64>> {
        self.pending_tag_setups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
