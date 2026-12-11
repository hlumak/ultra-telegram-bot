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
";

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
    use super::Store;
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
