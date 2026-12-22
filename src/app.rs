//! Shared state and the routing of incoming messages to handlers.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use anyhow::Result;
use frankenstein::types::{CallbackQuery, ChatMemberUpdated, Message};
use tracing::{debug, error};

use crate::command::Command;
use crate::downloader::Downloader;
use crate::ears::Ears;
use crate::games;
use crate::handlers::access::Press;
use crate::handlers::admin_screens::Tap;
use crate::handlers::uno::Uno;
use crate::handlers::{
    about, access, admin, convert, download, keyboard, music, quote, random, tag, talk, uno,
};
use crate::llm::Llm;
use crate::media_links;
use crate::members::Members;
use crate::money;
use crate::music::{Catalog, YOUTUBE_MUSIC};
use crate::rates::Rates;
use crate::store::Store;
use crate::telegram::{Bot, is_group, is_private};
use crate::trokhym::Memory;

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
    /// Where songs are searched for.
    pub catalog: Catalog,
    /// The owner, who decides who may use the bot. `None` leaves it open to everyone.
    pub admin_id: Option<u64>,
    /// Трохим, who talks in the groups. `None` when no model is configured for him.
    pub talk: Option<Talk>,
    /// The game of UNO. `None` when no Mini App is configured for it.
    pub uno: Option<Uno>,
    /// Users who ran `/set_tag_msg` in a group and now owe the bot a private
    /// message with the new content: user id → group chat id.
    pending_tag_setups: Mutex<HashMap<u64, i64>>,
    /// The lists of songs one of which is being fetched right now, each by
    /// its chat and message id: a second press on such a list waits its turn.
    songs_loading: Mutex<HashSet<(i64, i32)>>,
}

/// What Трохим talks with: the model that speaks for him, what he hears
/// speech with and what he remembers of the chats.
pub struct Talk {
    pub llm: Llm,
    /// `None` when no service that recognizes speech is configured: he is
    /// then deaf to voice messages.
    pub ears: Option<Ears>,
    pub memory: Memory,
}

/// Holds a list of songs while one of them is fetched, and lets go of it
/// when dropped, however the fetching ends.
pub struct SongClaim<'a> {
    app: &'a App,
    list: (i64, i32),
}

impl Drop for SongClaim<'_> {
    fn drop(&mut self) {
        self.app.songs_loading().remove(&self.list);
    }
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
        let catalog = Catalog::new(bot.http(), YOUTUBE_MUSIC.to_owned());
        Self {
            bot,
            bot_id,
            bot_username,
            store,
            members,
            downloader,
            rates,
            catalog,
            admin_id: None,
            talk: None,
            uno: None,
            pending_tag_setups: Mutex::default(),
            songs_loading: Mutex::default(),
        }
    }

    /// Hands the bot to its owner: from then on it serves only whom they allowed.
    #[must_use]
    pub fn owned_by(mut self, admin_id: Option<u64>) -> Self {
        self.admin_id = admin_id;
        self
    }

    /// Puts Трохим in the bot, speaking through `llm`; without one he stays out.
    #[must_use]
    pub fn talking_through(mut self, llm: Option<Llm>) -> Self {
        self.talk = llm.map(|llm| Talk {
            llm,
            ears: None,
            memory: Memory::default(),
        });
        self
    }

    /// Lets Трохим, if he is in the bot, hear voice messages through `ears`.
    #[must_use]
    pub fn hearing_through(mut self, ears: Option<Ears>) -> Self {
        if let Some(talk) = &mut self.talk {
            talk.ears = ears;
        }
        self
    }

    /// Puts the game of UNO in the bot; without one `/uno` is no command.
    #[must_use]
    pub fn playing_uno(mut self, uno: Option<Uno>) -> Self {
        self.uno = uno;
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

    /// Handles an edit of a message. Only Трохим minds: a price or a link is
    /// answered once, as it was first written.
    pub async fn handle_edit(&self, message: Message) {
        talk::hear_edited(self, &message).await;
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
        if let Some(id) = music::picked(data) {
            return music::pick(self, query, id).await;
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
        // A group that becomes a supergroup numbers its messages anew, so the
        // old ones cannot be kept among them.
        let left = (message.migrate_to_chat_id)
            .map_or(message.migrate_from_chat_id, |_| Some(message.chat.id));
        if let Some(old_id) = left {
            talk::forget(self, old_id).await;
        }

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
            Some(Command::Music) => music::command(self, message).await,
            Some(Command::ToggleGames) => random::toggle(self, message).await,
            Some(Command::Quote) => quote::make(self, message).await,
            Some(Command::SaveQuote) => quote::save(self, message).await,
            Some(Command::DropQuote) => quote::drop_saved(self, message).await,
            Some(Command::Admin) if is_private(message) && self.is_from_owner(message) => {
                admin::open(self, message).await
            }
            Some(Command::Start | Command::Admin) => Ok(()),
            Some(Command::Uno) => match &self.uno {
                Some(uno) => uno::command(self, uno, message).await,
                None => self.route_plain(message).await,
            },
            None => self.route_plain(message).await,
        }
    }

    /// A message that is not a command: a game of chance, something said to
    /// Трохим, money to convert, a video link to fetch, or (privately) the
    /// content a user owes after `/set_tag_msg`.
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

        // Трохим takes seconds to answer: the money and the links do not wait for him.
        let (handled, ()) = tokio::join!(
            self.route_money_and_links(message, text),
            talk::hear(self, message)
        );
        handled
    }

    async fn route_money_and_links(&self, message: &Message, text: &str) -> Result<()> {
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

    /// Takes the list of songs in `message_id` of `chat_id` for one fetch.
    /// `None` when a fetch from that list is already running.
    pub fn claim_song_list(&self, chat_id: i64, message_id: i32) -> Option<SongClaim<'_>> {
        let list = (chat_id, message_id);
        // The lock is let go before the claim exists: a claim takes it again when dropped.
        let free = self.songs_loading().insert(list);
        free.then(|| SongClaim { app: self, list })
    }

    fn songs_loading(&self) -> MutexGuard<'_, HashSet<(i64, i32)>> {
        self.songs_loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
        ANSWER, NOTHING, RATES, SENT, app, app_that_talks, body, group_message, method,
        private_message, serve,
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
    async fn money_next_to_his_name_is_still_converted() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![(200, RATES)]).await;
        let llm = serve(vec![ANSWER]).await;
        let (app, _dir) = app_that_talks(&telegram, &rates, &llm).await;

        app.handle(group_message("Трохиме, позич 100 грн")).await;

        let texts: Vec<String> = (telegram.requests().iter())
            .map(|request| body(request)["text"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(texts.iter().any(|text| text == "Шо треба?"), "{texts:?}");
        assert!(texts.iter().any(|text| text.starts_with("🇺🇦")), "{texts:?}");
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
