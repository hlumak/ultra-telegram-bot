//! Shared state and the routing of incoming messages to handlers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use anyhow::Result;
use frankenstein::types::{CallbackQuery, ChatMemberUpdated, Message};
use tracing::{debug, error};

use crate::command::Command;
use crate::downloader::Downloader;
use crate::games;
use crate::handlers::access::Press;
use crate::handlers::admin_screens::Tap;
use crate::handlers::{about, access, admin, convert, download, keyboard, quote, random, tag};
use crate::media_links;
use crate::members::Members;
use crate::money;
use crate::rates::Rates;
use crate::store::Store;
use crate::telegram::{Bot, is_group, is_private};

pub struct App {
    pub bot: Bot,
    pub bot_id: u64,
    pub bot_username: String,
    pub store: Store,
    /// `None` when `MTProto` credentials are not configured.
    pub members: Option<Members>,
    /// `None` when the download tools could not be installed.
    pub downloader: Option<Arc<Downloader>>,
    pub rates: Rates,
    /// The owner, who decides who may use the bot. `None` leaves it open to everyone.
    pub admin_id: Option<u64>,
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
        rates: Rates,
    ) -> Self {
        Self {
            bot,
            bot_id,
            bot_username,
            store,
            members,
            downloader,
            rates,
            admin_id: None,
            pending_tag_setups: Mutex::default(),
        }
    }

    /// Hands the bot to its owner: from then on it serves only whom they allowed.
    #[must_use]
    pub fn owned_by(mut self, admin_id: Option<u64>) -> Self {
        self.admin_id = admin_id;
        self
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

    /// Handles a change of the bot's own membership in a chat.
    pub async fn handle_membership(&self, update: ChatMemberUpdated) {
        if let Err(error) = access::membership(self, &update).await {
            error!(
                chat = update.chat.id,
                "handling a membership change failed: {error:#}"
            );
        }
    }

    /// Handles a press of a button under one of the bot's messages.
    pub async fn handle_callback(&self, query: CallbackQuery) {
        if let Err(error) = self.route_press(&query).await {
            error!(user = query.from.id, "handling a button failed: {error:#}");
        }
    }

    async fn route_press(&self, query: &CallbackQuery) -> Result<()> {
        let data = query.data.as_deref().unwrap_or_default();
        // The panel of the version before the menu: its buttons lead to the menu.
        if data.starts_with("panel:") {
            return admin::tap(self, query, Tap::Home).await;
        }
        if let Some(tap) = Tap::parse(data) {
            return admin::tap(self, query, tap).await;
        }
        if let Some(press) = Press::parse(data) {
            return access::answer_request(self, query, press).await;
        }

        // What is left is the button that removes an answer of the bot.
        let chat_id = access::message_of(query).map(|(chat_id, _)| chat_id);
        match chat_id {
            Some(chat_id) if !access::serves(self, chat_id, query.from.id).await? => {
                access::acknowledge(self, query, None).await
            }
            _ => convert::remove(self, query).await,
        }
    }

    async fn route(&self, message: &Message) -> Result<()> {
        if !access::admit(self, message).await? {
            return Ok(());
        }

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
            Some(Command::ToggleGames) => random::toggle(self, message).await,
            Some(Command::Quote) => quote::make(self, message).await,
            Some(Command::SaveQuote) => quote::save(self, message).await,
            Some(Command::DropQuote) => quote::drop_saved(self, message).await,
            Some(Command::Admin) if is_private(message) && self.is_from_owner(message) => {
                admin::open(self, message).await
            }
            Some(Command::Start | Command::Admin) => Ok(()),
            None => self.route_plain(message).await,
        }
    }

    /// A message that is not a command: a game of chance, money to convert,
    /// a video link to fetch, or (privately) the content a user owes after
    /// `/set_tag_msg`.
    async fn route_plain(&self, message: &Message) -> Result<()> {
        let text = download::text_of(message);
        let owes_tag_message = message
            .from
            .as_ref()
            .is_some_and(|user| self.pending_tag_setups().contains_key(&user.id));
        // What the user owes comes first, even if it mentions a price or a link.
        if is_private(message) && owes_tag_message {
            return tag::finish_setup(self, message).await;
        }

        if let Some(game) = games::parse(text) {
            return random::play(self, message, game).await;
        }

        let amounts = money::find(text);
        let links = media_links::find(text);
        if !amounts.is_empty() {
            convert::reply(self, message, &amounts).await?;
        }

        if !links.is_empty() {
            download::post_all(self, message, &links).await
        } else if is_private(message) && amounts.is_empty() {
            tag::finish_setup(self, message).await
        } else {
            Ok(())
        }
    }

    fn is_from_owner(&self, message: &Message) -> bool {
        (message.from.as_ref()).is_some_and(|user| access::is_owner(self, user.id))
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

#[cfg(test)]
mod tests {
    use crate::testing::{
        NOTHING, RATES, SENT, app, body, group_message, method, private_message, serve,
    };
    use crate::texts;

    #[tokio::test]
    async fn money_in_a_private_chat_is_converted() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![(200, RATES)]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(private_message("100 грн")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        let text = body(&requests[0])["text"].as_str().unwrap().to_owned();
        assert!(text.starts_with("🇺🇦 <b>100\u{a0}₴</b>\n"), "{text}");
    }

    #[tokio::test]
    async fn a_private_message_without_money_is_still_about_the_tag_message() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(private_message("привіт")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], texts::NO_PENDING_REQUEST);
    }

    #[tokio::test]
    async fn an_awaited_tag_message_that_mentions_money_is_saved_not_converted() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![(200, RATES)]).await;
        let (app, _dir) = app(&telegram, &rates).await;
        app.pending_tag_setups().insert(5, -100);

        app.handle(private_message("Скидаємось по 200 грн!")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        assert_eq!(body(&requests[0])["text"], texts::TAG_MESSAGE_UPDATED);
        assert_eq!(rates.requests(), NOTHING);
        assert!(app.store.tag_message(-100).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_command_that_mentions_money_is_only_a_command() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![(200, RATES)]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("/about 50$")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["text"], texts::ABOUT);
        assert_eq!(rates.requests(), NOTHING);
    }
}
