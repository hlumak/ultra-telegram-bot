//! Per-group settings in a local `SQLite` file.

use std::path::Path;

use anyhow::{Context, Result};
use libsql::{Builder, Connection, params};

use crate::tag_message::TagMessage;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS tag_messages (
        chat_id    INTEGER PRIMARY KEY,
        payload    TEXT    NOT NULL,
        updated_at INTEGER NOT NULL DEFAULT (unixepoch())
    );
    CREATE TABLE IF NOT EXISTS sticker_packs (
        chat_id  INTEGER PRIMARY KEY,
        name     TEXT    NOT NULL,
        owner_id INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS game_optouts (
        chat_id INTEGER NOT NULL,
        user_id INTEGER NOT NULL,
        PRIMARY KEY (chat_id, user_id)
    );
";

/// The sticker pack of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    /// The name in the pack's address, `t.me/addstickers/<name>`.
    pub name: String,
    /// Telegram wants every pack to belong to a person: here, to whoever saved the first sticker.
    pub owner_id: u64,
}

#[derive(Clone)]
pub struct Store {
    connection: Connection,
}

impl Store {
    /// Opens the database at `path`, creating it and its tables if needed.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let connection = Builder::new_local(path)
            .build()
            .await
            .and_then(|database| database.connect())
            .with_context(|| format!("cannot open the database at {}", path.display()))?;

        connection
            .execute_batch(SCHEMA)
            .await
            .context("cannot create the database tables")?;

        Ok(Self { connection })
    }

    /// The tag message of the group, or `None` if it never set one.
    pub async fn tag_message(&self, chat_id: i64) -> Result<Option<TagMessage>> {
        let mut rows = self
            .connection
            .query(
                "SELECT payload FROM tag_messages WHERE chat_id = ?1",
                params![chat_id],
            )
            .await?;

        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let payload: String = row.get(0)?;
        let message = serde_json::from_str(&payload)
            .with_context(|| format!("stored tag message of chat {chat_id} is unreadable"))?;
        Ok(Some(message))
    }

    /// The sticker pack of the group, or `None` if it has not started one.
    pub async fn pack(&self, chat_id: i64) -> Result<Option<Pack>> {
        let mut rows = self
            .connection
            .query(
                "SELECT name, owner_id FROM sticker_packs WHERE chat_id = ?1",
                params![chat_id],
            )
            .await?;

        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let owner_id: i64 = row.get(1)?;
        Ok(Some(Pack {
            name: row.get(0)?,
            owner_id: u64::try_from(owner_id)
                .with_context(|| format!("stored pack owner of chat {chat_id} is unreadable"))?,
        }))
    }

    pub async fn set_pack(&self, chat_id: i64, pack: &Pack) -> Result<()> {
        let owner_id = i64::try_from(pack.owner_id).context("the owner id is out of range")?;
        self.connection
            .execute(
                "INSERT INTO sticker_packs (chat_id, name, owner_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT (chat_id) DO UPDATE
                 SET name = excluded.name, owner_id = excluded.owner_id",
                params![chat_id, pack.name.as_str(), owner_id],
            )
            .await?;
        Ok(())
    }

    /// The users who do not take part in the games of the group.
    pub async fn opted_out(&self, chat_id: i64) -> Result<Vec<i64>> {
        let mut rows = self
            .connection
            .query(
                "SELECT user_id FROM game_optouts WHERE chat_id = ?1 ORDER BY user_id",
                params![chat_id],
            )
            .await?;

        let mut users = Vec::new();
        while let Some(row) = rows.next().await? {
            users.push(row.get(0)?);
        }
        Ok(users)
    }

    /// Takes the user out of the games of the group, or back in if they were
    /// out. Returns whether they play now.
    pub async fn toggle_playing(&self, chat_id: i64, user_id: i64) -> Result<bool> {
        let returned = self
            .connection
            .execute(
                "DELETE FROM game_optouts WHERE chat_id = ?1 AND user_id = ?2",
                params![chat_id, user_id],
            )
            .await?;
        if returned > 0 {
            return Ok(true);
        }

        self.connection
            .execute(
                "INSERT INTO game_optouts (chat_id, user_id) VALUES (?1, ?2)",
                params![chat_id, user_id],
            )
            .await?;
        Ok(false)
    }

    pub async fn set_tag_message(&self, chat_id: i64, message: &TagMessage) -> Result<()> {
        let payload = serde_json::to_string(message)?;
        self.connection
            .execute(
                "INSERT INTO tag_messages (chat_id, payload) VALUES (?1, ?2)
                 ON CONFLICT (chat_id) DO UPDATE
                 SET payload = excluded.payload, updated_at = unixepoch()",
                params![chat_id, payload],
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Pack, Store};
    use crate::tag_message::{MediaKind, TagMessage};

    fn text(text: &str) -> TagMessage {
        TagMessage::Text {
            text: text.to_owned(),
            entities: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_group_without_a_tag_message_has_none() {
        let store = Store::open(":memory:").await.unwrap();
        assert_eq!(store.tag_message(-1).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_latest_tag_message_of_each_group_is_kept() {
        let store = Store::open(":memory:").await.unwrap();
        let sticker = TagMessage::Media {
            kind: MediaKind::Sticker,
            file_id: "file".to_owned(),
            caption: None,
            caption_entities: Vec::new(),
        };

        store.set_tag_message(-1, &text("first")).await.unwrap();
        store.set_tag_message(-1, &text("second")).await.unwrap();
        store.set_tag_message(-2, &sticker).await.unwrap();

        assert_eq!(store.tag_message(-1).await.unwrap(), Some(text("second")));
        assert_eq!(store.tag_message(-2).await.unwrap(), Some(sticker));
    }

    #[tokio::test]
    async fn the_sticker_pack_of_each_group_is_remembered() {
        let store = Store::open(":memory:").await.unwrap();
        let pack = |name: &str, owner_id| Pack {
            name: name.to_owned(),
            owner_id,
        };
        assert_eq!(store.pack(-1).await.unwrap(), None);

        store.set_pack(-1, &pack("first", 5)).await.unwrap();
        store.set_pack(-2, &pack("second", 6)).await.unwrap();

        assert_eq!(store.pack(-1).await.unwrap(), Some(pack("first", 5)));
        assert_eq!(store.pack(-2).await.unwrap(), Some(pack("second", 6)));
    }

    #[tokio::test]
    async fn nobody_has_opted_out_of_the_games_at_first() {
        let store = Store::open(":memory:").await.unwrap();
        assert_eq!(store.opted_out(-1).await.unwrap(), [] as [i64; 0]);
    }

    #[tokio::test]
    async fn opting_out_of_the_games_is_per_group_and_can_be_undone() {
        let store = Store::open(":memory:").await.unwrap();

        assert!(!store.toggle_playing(-1, 5).await.unwrap(), "5 left");
        assert!(!store.toggle_playing(-1, 6).await.unwrap(), "6 left");
        assert!(!store.toggle_playing(-2, 5).await.unwrap(), "5 left -2");
        assert!(store.toggle_playing(-1, 5).await.unwrap(), "5 is back");

        assert_eq!(store.opted_out(-1).await.unwrap(), [6]);
        assert_eq!(store.opted_out(-2).await.unwrap(), [5]);
    }

    #[tokio::test]
    async fn data_survives_reopening_the_file() {
        let path = std::env::temp_dir().join(format!("ultra-bot-test-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);

        Store::open(&path)
            .await
            .unwrap()
            .set_tag_message(-5, &text("kept"))
            .await
            .unwrap();
        let reopened = Store::open(&path).await.unwrap();

        assert_eq!(reopened.tag_message(-5).await.unwrap(), Some(text("kept")));
        let _ = std::fs::remove_file(&path);
    }
}
