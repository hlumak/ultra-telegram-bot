//! Lists the members of a group and reads its messages by their ids.
//!
//! The Bot API has no method for either, so the bot also signs in over `MTProto`
//! (Telegram's native protocol) with the same token and asks there.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, anyhow};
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
