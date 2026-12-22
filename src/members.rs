//! Lists the members of a group and reads its messages by their ids.
//!
//! The Bot API has no method for either, so the bot also signs in over `MTProto`
//! (Telegram's native protocol) with the same token and asks there.

use std::collections::HashMap;
use std::iter::successors;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, anyhow, bail};
use grammers_client::peer::Peer;
use grammers_client::sender::SenderPoolFatHandle;
use grammers_client::session::storages::SqliteSession;
use grammers_client::session::types::{PeerId, PeerKind, PeerRef};
use grammers_client::{Client, SenderPool, tl};
use tokio::task::{JoinHandle, JoinSet};
use tracing::info;

use crate::config::MtprotoConfig;
use crate::mentions::Member;
use crate::quote::Content;
use crate::quoted::{self, Preview};
use crate::trokhym::{Present, Said};

/// A message of a group, as far as a quote needs it.
pub struct Fetched {
    pub id: i32,
    /// Tells authors apart; zero when the sender is unknown.
    pub author_id: i64,
    pub name: String,
    /// The sender's account, if the sender is a person or a bot.
    pub user: Option<u64>,
    /// The tag the sender carries in the group, or their title as an admin.
    pub tag: Option<String>,
    /// What the message holds, with its picture already fetched if it has one.
    pub content: Content,
}

/// How many messages Telegram is asked about at once.
const AT_ONCE: i32 = 100;
/// How many times the messages after a moment are asked for: what follows
/// may be deleted, or hold no words.
const READS: usize = 5;

pub struct Members {
    client: Client,
    pool: SenderPoolFatHandle,
    pool_task: JoinHandle<()>,
    /// Supergroups already looked up, keyed by Bot API chat id.
    known_peers: Mutex<HashMap<i64, PeerRef>>,
}

impl Members {
    /// Connects and signs in as the bot, reusing the session saved at `session_path`.
    pub async fn connect(
        config: &MtprotoConfig,
        bot_token: &str,
        session_path: &Path,
    ) -> Result<Self> {
        let session = SqliteSession::open(session_path).await.map_err(|error| {
            anyhow!(
                "cannot open the session at {}: {error}",
                session_path.display()
            )
        })?;

        let SenderPool {
            runner,
            mut updates,
            handle,
        } = SenderPool::new(Arc::new(session), config.api_id);
        let client = Client::new(handle.clone());
        let pool_task = tokio::spawn(runner.run());
        // Updates arrive over the Bot API; the copies pushed here are only drained.
        tokio::spawn(async move { while updates.recv().await.is_some() {} });

        if !client.is_authorized().await? {
            client
                .bot_sign_in(bot_token, &config.api_hash)
                .await
                .context("MTProto sign-in failed: check API_ID and API_HASH")?;
            info!("signed in over MTProto");
        }

        Ok(Self {
            client,
            pool: handle,
            pool_task,
            known_peers: Mutex::default(),
        })
    }

    /// The human, non-deleted members of the group with this Bot API chat id.
    pub async fn list(&self, chat_id: i64) -> Result<Vec<Member>> {
        let peer = self.peer(chat_id).await?;
        let mut participants = self.client.iter_participants(peer);
        let mut members = Vec::new();

        while let Some(participant) = participants.next().await? {
            let user = participant.user;
            if user.is_bot() || user.deleted() {
                continue;
            }
            let Some(id) = user.id().bare_id() else {
                continue;
            };
            members.push(Member {
                id,
                username: user.username().map(str::to_owned),
                first_name: user.first_name().unwrap_or_default().to_owned(),
            });
        }
        Ok(members)
    }

    /// Everybody in the group with this Bot API chat id, bots among them.
    pub async fn present(&self, chat_id: i64) -> Result<Vec<Present>> {
        let peer = self.peer(chat_id).await?;
        let mut participants = self.client.iter_participants(peer);
        let mut present = Vec::new();

        while let Some(participant) = participants.next().await? {
            let user = participant.user;
            if user.deleted() {
                continue;
            }
            present.push(Present {
                name: user.full_name(),
                username: user.username().map(str::to_owned),
                bot: user.is_bot(),
            });
        }
        Ok(present)
    }

    /// What was said in the supergroup from the moment `since` on, in seconds
    /// of Unix time, oldest first and `at_most` of it. `newest` is the id of
    /// its latest message. Messages without words are left out.
    pub async fn since(
        &self,
        chat_id: i64,
        since: i64,
        newest: i32,
        at_most: usize,
    ) -> Result<Vec<Said>> {
        let peer = self.peer(chat_id).await?;
        // Only a supergroup numbers its own messages, in the order they came.
        if peer.id.kind() != PeerKind::Channel {
            bail!("the past of {chat_id} cannot be read: it is not a supergroup");
        }

        let mut search = Search::new(newest, since);
        while let Some(ids) = search.asks() {
            let found = self.client.get_messages_by_id(peer, &ids).await?;
            let dated: Vec<(i32, i64)> = (found.into_iter().flatten())
                .map(|message| (message.id(), message.date().as_second()))
                .collect();
            if !search.narrow(&dated) {
                break;
            }
        }
        let mut next = search.low;

        let mut said = Vec::new();
        for _ in 0..READS {
            if next > newest || said.len() >= at_most {
                break;
            }
            let ids: Vec<i32> = (next..=newest).take(AT_ONCE as usize).collect();
            next = next.saturating_add(AT_ONCE);
            let found = self.client.get_messages_by_id(peer, &ids).await?;

            for message in found.into_iter().flatten() {
                let at = message.date().as_second();
                let text = message.text().trim();
                let spoken = matches!(message.raw, tl::enums::Message::Message(_));
                if !spoken || at < since || text.is_empty() {
                    continue;
                }
                let author = match message.sender() {
                    Some(Peer::User(user)) => user.full_name(),
                    Some(other) => other.name().unwrap_or_default().to_owned(),
                    None => String::new(),
                };
                said.push(Said::by(&author, text, at));
            }
        }
        said.truncate(at_most);
        Ok(said)
    }

    /// The messages of the group with these ids, in the order asked for.
    /// Deleted ones and service notices ("Ann joined") are left out.
    pub async fn messages(&self, chat_id: i64, ids: &[i32]) -> Result<Vec<Fetched>> {
        let peer = self.peer(chat_id).await?;
        let found = self.client.get_messages_by_id(peer, ids).await?;

        let (mut messages, previews): (Vec<Fetched>, Vec<Option<Preview>>) = found
            .into_iter()
            .flatten()
            // A deleted message comes back empty, and a notice is not something said.
            .filter(|message| matches!(message.raw, tl::enums::Message::Message(_)))
            .map(|message| {
                let sender = message.sender();
                let author_id = sender
                    .and_then(|sender| sender.id().bare_id())
                    .unwrap_or_default();
                let (name, user) = match sender {
                    Some(Peer::User(user)) => (user.full_name(), u64::try_from(author_id).ok()),
                    Some(other) => (other.name().unwrap_or_default().to_owned(), None),
                    None => (String::new(), None),
                };
                let tag = match &message.raw {
                    tl::enums::Message::Message(raw) => raw.from_rank.clone(),
                    _ => None,
                };
                let (content, preview) = quoted::held(&message);
                let fetched = Fetched {
                    id: message.id(),
                    author_id,
                    name,
                    user,
                    tag,
                    content,
                };
                (fetched, preview)
            })
            .unzip();

        // The pictures are fetched side by side: a quote may hold ten of them.
        let mut downloads = JoinSet::new();
        for (index, preview) in previews.into_iter().enumerate() {
            let Some(preview) = preview else { continue };
            let client = self.client.clone();
            downloads.spawn(async move { (index, preview.download(&client).await) });
        }
        while let Some(downloaded) = downloads.join_next().await {
            // A picture that cannot be had stays empty, and its label is drawn.
            if let Ok((index, Some(bytes))) = downloaded {
                let empty = Content::Text(String::new());
                let content = std::mem::replace(&mut messages[index].content, empty);
                messages[index].content = content.with_image(bytes);
            }
        }
        Ok(messages)
    }

    /// Closes the connection and waits for it to wind down.
    pub async fn shutdown(self) {
        self.pool.quit();
        let _ = self.pool_task.await;
    }

    async fn peer(&self, chat_id: i64) -> Result<PeerRef> {
        let id = PeerId::from_bot_api_dialog_id(chat_id)
            .with_context(|| format!("{chat_id} is not a valid chat id"))?;
        let ambient = id.to_ambient_ref();

        // A basic group is addressed by id alone; a supergroup also needs its access hash.
        if id.kind() != PeerKind::Channel {
            return Ok(ambient);
        }
        if let Some(known) = self.lock_peers().get(&chat_id) {
            return Ok(*known);
        }

        let peer = self
            .client
            .resolve_peer(ambient)
            .await
            .with_context(|| format!("cannot look up chat {chat_id}"))?;
        let resolved = peer.to_ref().await.ok().flatten().unwrap_or(ambient);

        self.lock_peers().insert(chat_id, resolved);
        Ok(resolved)
    }

    fn lock_peers(&self) -> std::sync::MutexGuard<'_, HashMap<i64, PeerRef>> {
        self.known_peers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The search for the first message written at a moment or later, among
/// those numbered from 1 to the newest.
///
/// Messages are numbered in the order they came. The first question goes back
/// from the newest in growing steps, since most of what is looked for was said
/// lately: the last thousand messages take one answer. Each answer after that
/// narrows the search a hundredfold: a million messages take three. It ends
/// within a hundred messages before the one looked for.
struct Search {
    /// The message looked for is one of `low..=high`; `high` is one past the
    /// newest message if there is none.
    low: i32,
    high: i32,
    /// The moment, in seconds of Unix time.
    since: i64,
    /// Whether nothing has been asked yet.
    fresh: bool,
}

impl Search {
    fn new(newest: i32, since: i64) -> Self {
        Self {
            low: 1,
            high: newest.saturating_add(1),
            since,
            fresh: true,
        }
    }

    /// The ids of the messages to ask about next. `None` once the search is over.
    fn asks(&self) -> Option<Vec<i32>> {
        let step = (self.high - self.low) / AT_ONCE;
        if step == 0 {
            return None;
        }
        if self.fresh {
            let back = successors(Some(AT_ONCE), |back| back.checked_add(back / 10));
            let ids = back.map(|back| self.high - back);
            return Some(
                ids.take_while(|id| *id >= self.low)
                    .take(AT_ONCE as usize)
                    .collect(),
            );
        }
        Some((0..AT_ONCE).map(|nth| self.low + nth * step).collect())
    }

    /// Narrows the search by when the messages asked about were written:
    /// `found` holds the id and the moment of each that is not deleted.
    /// `false` if all of them are, which leaves nothing to go on.
    fn narrow(&mut self, found: &[(i32, i64)]) -> bool {
        self.fresh = false;
        let earlier = (found.iter().filter(|(_, at)| *at < self.since))
            .map(|(id, _)| *id)
            .max();
        let later = (found.iter().filter(|(_, at)| *at >= self.since))
            .map(|(id, _)| *id)
            .min();
        self.low = earlier.map_or(self.low, |id| self.low.max(id + 1));
        self.high = later.map_or(self.high, |id| self.high.min(id));
        earlier.is_some() || later.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::Search;

    /// Looks for `since` among `newest` messages, the message `id` written at
    /// the moment `id * 10` and every third one deleted. Gives where the
    /// search ended and how many times the messages were asked about.
    fn looked_for(newest: i32, since: i64) -> (i32, usize) {
        let mut search = Search::new(newest, since);
        let mut asked = 0;
        while let Some(ids) = search.asks() {
            asked += 1;
            assert!(
                ids.len() <= 100,
                "{} messages asked about at once",
                ids.len()
            );
            let found: Vec<(i32, i64)> = ids
                .into_iter()
                .filter(|id| id % 3 != 0 && (1..=newest).contains(id))
                .map(|id| (id, i64::from(id) * 10))
                .collect();
            if !search.narrow(&found) {
                break;
            }
        }
        (search.low, asked)
    }

    #[test]
    fn a_moment_is_found_among_a_million_messages_in_a_few_answers() {
        let (found, asked) = looked_for(1_000_000, 4_567_890);
        assert!((456_689..=456_789).contains(&found), "{found}");
        assert!(asked <= 4, "asked {asked} times");
    }

    #[test]
    fn a_recent_moment_is_found_in_one_answer() {
        // People ask about today far more often than about last year, and
        // Telegram makes a bot that asks for many messages wait.
        for back in [150, 900, 990] {
            let id = 1_000_000 - back;
            let (found, asked) = looked_for(1_000_000, i64::from(id) * 10);
            assert!((id - 100..=id).contains(&found), "{found} for {id}");
            assert_eq!(asked, 1, "{back} back");
        }
        let (_, asked) = looked_for(1_000_000, 9_900_000);
        assert!(asked <= 2, "asked {asked} times");
    }

    #[test]
    fn a_moment_before_the_first_message_is_the_first_message() {
        assert_eq!(looked_for(1_000_000, 0).0, 1);
    }

    #[test]
    fn a_moment_after_the_last_message_is_past_it() {
        let (found, _) = looked_for(5000, 1_000_000);
        assert!((4901..=5001).contains(&found), "{found}");
    }

    #[test]
    fn a_short_chat_is_read_from_its_start() {
        assert_eq!(looked_for(40, 300), (1, 0));
    }
}
