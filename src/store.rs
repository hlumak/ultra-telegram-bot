//! Per-group settings, and what was said to Трохим, in a local `SQLite` file.

use std::cmp::Reverse;
use std::path::Path;

use anyhow::{Context, Result, bail};
use libsql::{Builder, Connection, Row, params};
use uno_link::Stage;

use crate::tag_message::TagMessage;
use crate::trokhym::{self, Said};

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
    CREATE TABLE IF NOT EXISTS songs (
        id       TEXT    PRIMARY KEY,
        file_id  TEXT    NOT NULL,
        saved_at INTEGER NOT NULL DEFAULT (unixepoch())
    );
    CREATE TABLE IF NOT EXISTS access (
        chat_id    INTEGER PRIMARY KEY,
        title      TEXT    NOT NULL DEFAULT '',
        status     TEXT    NOT NULL,
        updated_at INTEGER NOT NULL DEFAULT (unixepoch())
    );
    CREATE TABLE IF NOT EXISTS talk_answers (
        chat_id    INTEGER NOT NULL,
        message_id INTEGER NOT NULL,
        PRIMARY KEY (chat_id, message_id)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS said (
        chat_id    INTEGER NOT NULL,
        message_id INTEGER NOT NULL,
        at         INTEGER NOT NULL,
        line       TEXT    NOT NULL,
        PRIMARY KEY (chat_id, message_id)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS uno_tables (
        chat_id    INTEGER PRIMARY KEY,
        code       TEXT    NOT NULL UNIQUE,
        thread_id  INTEGER,
        message_id INTEGER,
        host_id    INTEGER,
        round      INTEGER NOT NULL,
        stage      TEXT,
        heard_at   INTEGER NOT NULL
    );
";

/// Lets in the groups the bot served before it had an access list. Their
/// names are not known yet: they are filled in as the groups write.
const SEED_ACCESS: &str = "
    INSERT OR IGNORE INTO access (chat_id, status)
    SELECT chat_id, 'allowed' FROM tag_messages WHERE chat_id < 0
    UNION SELECT chat_id, 'allowed' FROM sticker_packs WHERE chat_id < 0
    UNION SELECT chat_id, 'allowed' FROM game_optouts WHERE chat_id < 0;
    PRAGMA user_version = 1;
";

/// Whether a chat may use the bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The owner was asked and has not decided.
    Pending,
    Allowed,
    Denied,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Allowed => "allowed",
            Self::Denied => "denied",
        }
    }

    fn parse(status: &str) -> Result<Self> {
        match status {
            "pending" => Ok(Self::Pending),
            "allowed" => Ok(Self::Allowed),
            "denied" => Ok(Self::Denied),
            _ => bail!("stored access status `{status}` is unreadable"),
        }
    }
}

/// A group or a person on the access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub chat_id: i64,
    /// The name of the group or of the person; empty when not known yet.
    pub title: String,
    pub status: Status,
    /// When it came to stand so, in seconds since 1970.
    pub since: i64,
}

impl Access {
    /// Telegram numbers groups below zero and people above.
    pub fn is_group(&self) -> bool {
        self.chat_id < 0
    }
}

/// The sticker pack of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    /// The name in the pack's address, `t.me/addstickers/<name>`.
    pub name: String,
    /// Telegram wants every pack to belong to a person: here, to whoever saved the first sticker.
    pub owner_id: u64,
}

/// The newest UNO table of a group; the ones before it are forgotten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnoTable {
    pub chat_id: i64,
    /// What stands in the link that opens it.
    pub code: String,
    /// The topic of a forum the table was asked for in.
    pub thread_id: Option<i32>,
    /// The message about it; `None` when the round has none yet.
    pub message_id: Option<i32>,
    /// Who asked for it; `None` for an anonymous admin.
    pub host_id: Option<u64>,
    /// The last round the web server told about, 0 before the first.
    pub round: u32,
    /// How it stands; `None` until the web server tells.
    pub stage: Option<Stage>,
    /// When the web server last told about it, or when it was asked for, in
    /// seconds since 1970.
    pub heard_at: i64,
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

        let store = Self { connection };
        // Version 0 is a database from before the access list, or a new one.
        if store.version().await? == 0 {
            store
                .connection
                .execute_batch(SEED_ACCESS)
                .await
                .context("cannot start the access list")?;
        }
        Ok(store)
    }

    async fn version(&self) -> Result<i64> {
        let mut rows = self.connection.query("PRAGMA user_version", ()).await?;
        let row = rows.next().await?.context("the database has no version")?;
        Ok(row.get(0)?)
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

/// The songs the bot has sent before: Telegram keeps the files, so a song
/// asked for again is sent by its file id, without downloading it anew.
impl Store {
    /// Telegram's id of the audio file of the song, if the bot ever sent it.
    pub async fn song_file(&self, id: &str) -> Result<Option<String>> {
        let mut rows = self
            .connection
            .query("SELECT file_id FROM songs WHERE id = ?1", params![id])
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(row.get(0)?))
    }

    pub async fn set_song_file(&self, id: &str, file_id: &str) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO songs (id, file_id) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE
                 SET file_id = excluded.file_id, saved_at = unixepoch()",
                params![id, file_id],
            )
            .await?;
        Ok(())
    }

    /// Forgets the file of the song: Telegram no longer takes its id.
    pub async fn forget_song_file(&self, id: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM songs WHERE id = ?1", params![id])
            .await?;
        Ok(())
    }
}

/// Which messages of the bot are Трохим's answers, by their ids.
impl Store {
    /// Remembers that the message `message_id` of the chat is his answer.
    pub async fn add_answer(&self, chat_id: i64, message_id: i32) -> Result<()> {
        self.connection
            .execute(
                "INSERT OR IGNORE INTO talk_answers (chat_id, message_id) VALUES (?1, ?2)",
                params![chat_id, message_id],
            )
            .await?;
        Ok(())
    }

    /// Whether the message `message_id` of the chat is one of his answers.
    pub async fn is_answer(&self, chat_id: i64, message_id: i32) -> Result<bool> {
        let mut rows = self
            .connection
            .query(
                "SELECT 1 FROM talk_answers WHERE chat_id = ?1 AND message_id = ?2",
                params![chat_id, message_id],
            )
            .await?;
        Ok(rows.next().await?.is_some())
    }
}

/// How many of the last messages of a group are kept for Трохим. With the ages
/// below it keeps the file to a few megabytes a group.
const SAID_AT_MOST: i32 = 20_000;
const DAY: i64 = 24 * 60 * 60;
/// How old a message is when it is condensed, in seconds.
const OLD: i64 = 30 * DAY;
/// How old it is when it is let go of: Telegram still has it.
const TOO_OLD: i64 = 365 * DAY;

/// What was said in the groups Трохим is in, his own answers among it: what
/// he goes on from after a restart, and what he searches when asked.
impl Store {
    /// Writes down the message `message_id` of the chat, over what it said
    /// before if it was edited, and lets go of the one too many.
    pub async fn write_down(&self, chat_id: i64, message_id: i32, said: &Said) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO said (chat_id, message_id, at, line) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (chat_id, message_id) DO UPDATE SET line = excluded.line",
                params![chat_id, message_id, said.at, said.line.as_str()],
            )
            .await?;
        // The messages of a chat are numbered in the order they come.
        self.connection
            .execute(
                "DELETE FROM said WHERE chat_id = ?1 AND message_id <= ?2",
                params![chat_id, message_id.saturating_sub(SAID_AT_MOST)],
            )
            .await?;
        Ok(())
    }

    /// The groups of which something is written down.
    pub async fn talking_chats(&self) -> Result<Vec<i64>> {
        let mut rows = self
            .connection
            .query("SELECT DISTINCT chat_id FROM said", ())
            .await?;
        let mut chats = Vec::new();
        while let Some(row) = rows.next().await? {
            chats.push(row.get(0)?);
        }
        Ok(chats)
    }

    /// The last `at_most` messages of the chat with their ids, oldest first.
    pub async fn last_said(&self, chat_id: i64, at_most: usize) -> Result<Vec<(i32, String)>> {
        let mut rows = self
            .connection
            .query(
                "SELECT message_id, line FROM said WHERE chat_id = ?1
                 ORDER BY message_id DESC LIMIT ?2",
                params![chat_id, i64::try_from(at_most)?],
            )
            .await?;
        let mut said = Vec::new();
        while let Some(row) = rows.next().await? {
            said.push((row.get(0)?, row.get(1)?));
        }
        said.reverse();
        Ok(said)
    }

    /// When the earliest message kept of the chat was written.
    pub async fn first_said_at(&self, chat_id: i64) -> Result<Option<i64>> {
        let mut rows = self
            .connection
            .query(
                "SELECT at FROM said WHERE chat_id = ?1 ORDER BY message_id LIMIT 1",
                params![chat_id],
            )
            .await?;
        Ok(rows.next().await?.map(|row| row.get(0)).transpose()?)
    }

    /// How many messages of the chat are kept.
    pub async fn count_said(&self, chat_id: i64) -> Result<u64> {
        let mut rows = self
            .connection
            .query(
                "SELECT COUNT(*) FROM said WHERE chat_id = ?1",
                params![chat_id],
            )
            .await?;
        let row = rows.next().await?.context("a count came back empty")?;
        Ok(row.get(0)?)
    }

    /// What was said in the chat from the moment `since` on and before the
    /// message `before`, oldest first and `at_most` of it.
    pub async fn said_since(
        &self,
        chat_id: i64,
        since: i64,
        before: i32,
        at_most: usize,
    ) -> Result<Vec<Said>> {
        let mut rows = self
            .connection
            .query(
                "SELECT at, line FROM said
                 WHERE chat_id = ?1 AND message_id < ?2 AND at >= ?3
                 ORDER BY message_id LIMIT ?4",
                params![chat_id, before, since, i64::try_from(at_most)?],
            )
            .await?;
        let mut said = Vec::new();
        while let Some(row) = rows.next().await? {
            said.push(read_said(&row)?);
        }
        Ok(said)
    }

    /// What was said in the chat before the message `before` with any of
    /// `words` in it, given in lower case, oldest first. Of more than
    /// `at_most` those stay that hold the most of the words, then the latest.
    pub async fn said_with(
        &self,
        chat_id: i64,
        words: &[String],
        before: i32,
        at_most: usize,
    ) -> Result<Vec<Said>> {
        // `SQLite` knows the case of Latin letters only, so the words are
        // looked for here.
        let mut rows = self
            .connection
            .query(
                "SELECT at, line FROM said WHERE chat_id = ?1 AND message_id < ?2
                 ORDER BY message_id DESC",
                params![chat_id, before],
            )
            .await?;
        let mut found = Vec::new();
        let mut back = 0_usize;
        while let Some(row) = rows.next().await? {
            back += 1;
            let said = read_said(&row)?;
            let line = said.line.to_lowercase();
            let held = (words.iter())
                .filter(|word| line.contains(word.as_str()))
                .count();
            if held > 0 {
                found.push((Reverse(held), back, said));
            }
        }
        found.sort_by_key(|(held, back, _)| (*held, *back));
        found.truncate(at_most);
        found.sort_by_key(|(_, back, _)| Reverse(*back));
        Ok(found.into_iter().map(|(_, _, said)| said).collect())
    }

    /// Tidies up what is written down as of `now`, so that the file stays
    /// small: what is over a year old goes, and what is over a month old is
    /// condensed. Gives how many messages were let go of.
    pub async fn tidy_said(&self, now: i64) -> Result<u64> {
        let mut gone = self
            .connection
            .execute("DELETE FROM said WHERE at < ?1", params![now - TOO_OLD])
            .await?;

        let mut changes: Vec<(i64, i32, Option<String>)> = Vec::new();
        let mut rows = self
            .connection
            .query(
                "SELECT chat_id, message_id, line FROM said WHERE at < ?1",
                params![now - OLD],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let line: String = row.get(2)?;
            let condensed = trokhym::condensed(&line);
            if condensed.as_ref() != Some(&line) {
                changes.push((row.get(0)?, row.get(1)?, condensed));
            }
        }
        drop(rows);
        if gone == 0 && changes.is_empty() {
            return Ok(0);
        }

        // All at once: one by one, each would wait for the disk.
        let transaction = self.connection.transaction().await?;
        for (chat_id, message_id, condensed) in changes {
            if let Some(line) = condensed {
                transaction
                    .execute(
                        "UPDATE said SET line = ?3 WHERE chat_id = ?1 AND message_id = ?2",
                        params![chat_id, message_id, line],
                    )
                    .await?;
            } else {
                gone += transaction
                    .execute(
                        "DELETE FROM said WHERE chat_id = ?1 AND message_id = ?2",
                        params![chat_id, message_id],
                    )
                    .await?;
            }
        }
        transaction.commit().await?;
        // Only this gives the room back to the disk.
        self.connection.execute("VACUUM", ()).await?;
        Ok(gone)
    }

    /// Forgets all that was said in the chat.
    pub async fn forget_said(&self, chat_id: i64) -> Result<()> {
        self.connection
            .execute("DELETE FROM said WHERE chat_id = ?1", params![chat_id])
            .await?;
        Ok(())
    }
}

/// A row of the moment and the line of a message.
fn read_said(row: &Row) -> Result<Said> {
    Ok(Said {
        at: row.get(0)?,
        line: row.get(1)?,
    })
}

/// The access list: who may use the bot.
impl Store {
    /// Where the chat stands, or `None` if it never asked.
    pub async fn access(&self, chat_id: i64) -> Result<Option<Access>> {
        let mut rows = self
            .connection
            .query(
                "SELECT chat_id, title, status, updated_at FROM access WHERE chat_id = ?1",
                params![chat_id],
            )
            .await?;
        rows.next().await?.as_ref().map(read_access).transpose()
    }

    /// Records that the chat waits for the owner's decision. Returns `false`,
    /// changing nothing, when the chat is on the list already.
    pub async fn request_access(&self, chat_id: i64, title: &str) -> Result<bool> {
        let added = self
            .connection
            .execute(
                "INSERT INTO access (chat_id, title, status) VALUES (?1, ?2, 'pending')
                 ON CONFLICT (chat_id) DO NOTHING",
                params![chat_id, title],
            )
            .await?;
        Ok(added > 0)
    }

    /// Changes where a chat on the list stands. Returns `false` when it is not on the list.
    pub async fn set_access(&self, chat_id: i64, status: Status) -> Result<bool> {
        let changed = self
            .connection
            .execute(
                "UPDATE access SET status = ?2, updated_at = unixepoch() WHERE chat_id = ?1",
                params![chat_id, status.as_str()],
            )
            .await?;
        Ok(changed > 0)
    }

    /// Takes the chat off the list. Returns `false` when it was not there.
    pub async fn forget_access(&self, chat_id: i64) -> Result<bool> {
        let removed = self
            .connection
            .execute("DELETE FROM access WHERE chat_id = ?1", params![chat_id])
            .await?;
        Ok(removed > 0)
    }

    pub async fn rename_access(&self, chat_id: i64, title: &str) -> Result<()> {
        self.connection
            .execute(
                "UPDATE access SET title = ?2 WHERE chat_id = ?1",
                params![chat_id, title],
            )
            .await?;
        Ok(())
    }

    /// Carries the place of `from` on the list over to `to`: a group that
    /// becomes a supergroup gets a new id.
    pub async fn move_access(&self, from: i64, to: i64) -> Result<()> {
        self.connection
            .execute(
                "UPDATE OR REPLACE access SET chat_id = ?2 WHERE chat_id = ?1",
                params![from, to],
            )
            .await?;
        Ok(())
    }

    /// The whole list: those who wait first, then the allowed, then the
    /// denied; among each, groups before people, by name.
    pub async fn access_list(&self) -> Result<Vec<Access>> {
        let mut rows = self
            .connection
            .query(
                "SELECT chat_id, title, status, updated_at FROM access
                 ORDER BY CASE status WHEN 'pending' THEN 0 WHEN 'allowed' THEN 1 ELSE 2 END,
                          chat_id > 0, title, chat_id",
                (),
            )
            .await?;

        let mut list = Vec::new();
        while let Some(row) = rows.next().await? {
            list.push(read_access(&row)?);
        }
        Ok(list)
    }
}

/// The UNO tables, one for a group.
impl Store {
    pub async fn uno_table(&self, chat_id: i64) -> Result<Option<UnoTable>> {
        self.find_uno_table("chat_id = ?1", chat_id).await
    }

    pub async fn uno_table_by_code(&self, code: &str) -> Result<Option<UnoTable>> {
        self.find_uno_table("code = ?1", code).await
    }

    /// Makes `table` the table of its group, in place of the one before.
    pub async fn set_uno_table(&self, table: &UnoTable) -> Result<()> {
        let host_id = (table.host_id.map(i64::try_from).transpose())
            .context("the host's id is out of range")?;
        let stage = (table.stage.as_ref().map(serde_json::to_string)).transpose()?;
        self.connection
            .execute(
                "INSERT OR REPLACE INTO uno_tables
                 (chat_id, code, thread_id, message_id, host_id, round, stage, heard_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    table.chat_id,
                    table.code.as_str(),
                    table.thread_id,
                    table.message_id,
                    host_id,
                    table.round,
                    stage,
                    table.heard_at
                ],
            )
            .await?;
        Ok(())
    }

    /// Counts the time of a table nobody has opened yet from `now` on.
    pub async fn renew_unopened_uno_table(&self, code: &str, now: i64) -> Result<()> {
        self.connection
            .execute(
                "UPDATE uno_tables SET heard_at = ?2 WHERE code = ?1 AND stage IS NULL",
                params![code, now],
            )
            .await?;
        Ok(())
    }

    /// Records what the web server told about the table with this code. A
    /// round after the first has no message until it gets one of its own.
    pub async fn hear_of_uno_table(
        &self,
        code: &str,
        round: u32,
        stage: &Stage,
        heard_at: i64,
    ) -> Result<()> {
        let stage = serde_json::to_string(stage)?;
        self.connection
            .execute(
                "UPDATE uno_tables SET
                     message_id = CASE WHEN round BETWEEN 1 AND ?2 - 1 THEN NULL ELSE message_id END,
                     round = ?2, stage = ?3, heard_at = ?4
                 WHERE code = ?1",
                params![code, round, stage, heard_at],
            )
            .await?;
        Ok(())
    }

    /// Records which message, in which topic, is about the table with this code.
    pub async fn set_uno_message(
        &self,
        code: &str,
        thread_id: Option<i32>,
        message_id: i32,
    ) -> Result<()> {
        self.connection
            .execute(
                "UPDATE uno_tables SET thread_id = ?2, message_id = ?3 WHERE code = ?1",
                params![code, thread_id, message_id],
            )
            .await?;
        Ok(())
    }

    async fn find_uno_table(
        &self,
        condition: &str,
        value: impl Into<libsql::Value>,
    ) -> Result<Option<UnoTable>> {
        let query = format!(
            "SELECT chat_id, code, thread_id, message_id, host_id, round, stage, heard_at
             FROM uno_tables WHERE {condition}"
        );
        let mut rows = self.connection.query(&query, [value.into()]).await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let host_id: Option<i64> = row.get(4)?;
        let stage: Option<String> = row.get(6)?;
        Ok(Some(UnoTable {
            chat_id: row.get(0)?,
            code: row.get(1)?,
            thread_id: row.get(2)?,
            message_id: row.get(3)?,
            host_id: (host_id.map(u64::try_from).transpose())
                .context("the stored host of an UNO table is unreadable")?,
            round: row.get(5)?,
            stage: (stage.as_deref().map(serde_json::from_str).transpose())
                .context("the stored state of an UNO table is unreadable")?,
            heard_at: row.get(7)?,
        }))
    }
}

fn read_access(row: &Row) -> Result<Access> {
    let status: String = row.get(2)?;
    Ok(Access {
        chat_id: row.get(0)?,
        title: row.get(1)?,
        status: Status::parse(&status)?,
        since: row.get(3)?,
    })
}

#[cfg(test)]
mod tests {
    use uno_link::Stage;

    use super::{Pack, Status, Store, UnoTable};
    use crate::tag_message::{MediaKind, TagMessage};
    use crate::trokhym::Said;

    fn text(text: &str) -> TagMessage {
        TagMessage::Text {
            text: text.to_owned(),
            entities: Vec::new(),
        }
    }

    #[tokio::test]
    async fn his_answers_are_told_from_other_messages_of_their_chat() {
        let store = Store::open(":memory:").await.unwrap();
        assert!(!store.is_answer(-100, 9).await.unwrap());

        store.add_answer(-100, 9).await.unwrap();
        store.add_answer(-100, 9).await.unwrap();

        assert!(store.is_answer(-100, 9).await.unwrap());
        assert!(!store.is_answer(-100, 8).await.unwrap());
        assert!(!store.is_answer(-200, 9).await.unwrap());
    }

    /// A store that holds these lines of the chat -100, numbered from 1 and
    /// written a second apart.
    async fn store_with(lines: &[&str]) -> Store {
        let store = Store::open(":memory:").await.unwrap();
        for (id, line) in (1..).zip(lines) {
            write_down(&store, -100, id, line).await;
        }
        store
    }

    async fn write_down(store: &Store, chat_id: i64, message_id: i32, line: &str) {
        let said = Said {
            at: 1000 + i64::from(message_id),
            line: line.to_owned(),
        };
        store.write_down(chat_id, message_id, &said).await.unwrap();
    }

    fn lines(said: Vec<Said>) -> Vec<String> {
        said.into_iter().map(|said| said.line).collect()
    }

    #[tokio::test]
    async fn what_was_said_is_kept_corrected_and_forgotten() {
        let store = store_with(&["Ann: превіт", "Bob: шо", "Ann: нічо"]).await;
        write_down(&store, -200, 1, "Eve: таємниця").await;
        write_down(&store, -100, 1, "Ann: привіт").await;

        let last = store.last_said(-100, 2).await.unwrap();
        assert_eq!(
            last,
            [(2, "Bob: шо".to_owned()), (3, "Ann: нічо".to_owned())]
        );
        let all = store.last_said(-100, 10).await.unwrap();
        assert_eq!(all[0], (1, "Ann: привіт".to_owned()));
        assert_eq!(store.count_said(-100).await.unwrap(), 3);
        assert_eq!(store.first_said_at(-100).await.unwrap(), Some(1001));
        let mut chats = store.talking_chats().await.unwrap();
        chats.sort_unstable();
        assert_eq!(chats, [-200, -100]);

        store.forget_said(-100).await.unwrap();

        assert_eq!(store.count_said(-100).await.unwrap(), 0);
        assert_eq!(store.first_said_at(-100).await.unwrap(), None);
        assert_eq!(store.count_said(-200).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn only_the_last_messages_of_a_chat_are_kept() {
        let store = store_with(&["Ann: раз", "Ann: два"]).await;
        write_down(&store, -200, 1, "Eve: своє").await;

        write_down(&store, -100, 20_001, "Ann: три").await;

        let kept = store.last_said(-100, 10).await.unwrap();
        assert_eq!(
            kept,
            [(2, "Ann: два".to_owned()), (20_001, "Ann: три".to_owned())]
        );
        assert_eq!(store.count_said(-200).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn old_messages_are_condensed_and_the_oldest_let_go_of() {
        const DAY: i64 = 24 * 60 * 60;
        let store = Store::open(":memory:").await.unwrap();
        let now = 1_797_951_600;
        for (id, days, line) in [
            (1, 366, "Ann: торік"),
            (2, 364, "Ann: майже рік тому"),
            (3, 31, "Bob: ахаха"),
            (4, 31, "Bob (у відповідь на «Ann: шо»): нічо такого"),
            (5, 29, "Bob: ахаха"),
            (6, 29, "Bob (у відповідь на «Ann: шо»): нічо"),
        ] {
            let said = Said {
                at: now - days * DAY,
                line: line.to_owned(),
            };
            store.write_down(-100, id, &said).await.unwrap();
        }

        assert_eq!(store.tidy_said(now).await.unwrap(), 2);

        let kept = store.last_said(-100, 10).await.unwrap();
        let kept: Vec<(i32, &str)> = kept.iter().map(|(id, line)| (*id, line.as_str())).collect();
        assert_eq!(
            kept,
            [
                (2, "Ann: майже рік тому"),
                (4, "Bob: нічо такого"),
                (5, "Bob: ахаха"),
                (6, "Bob (у відповідь на «Ann: шо»): нічо"),
            ]
        );
        assert_eq!(store.tidy_said(now).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_file_gets_smaller_once_old_messages_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bot.db");
        let store = Store::open(&path).await.unwrap();
        for id in 1..=300 {
            write_down(&store, -100, id, &"я".repeat(500)).await;
        }
        let full = std::fs::metadata(&path).unwrap().len();

        assert_eq!(store.tidy_said(1_797_951_600).await.unwrap(), 300);

        let left = std::fs::metadata(&path).unwrap().len();
        assert!(left * 2 < full, "{full} bytes became {left}");
    }

    #[tokio::test]
    async fn what_was_said_is_read_from_a_moment_on() {
        let store = store_with(&["Ann: раз", "Ann: два", "Ann: три", "Ann: чотири"]).await;
        write_down(&store, -200, 3, "Eve: своє").await;

        let said = store.said_since(-100, 1002, 4, 10).await.unwrap();
        assert_eq!(said[0].at, 1002);
        assert_eq!(lines(said), ["Ann: два", "Ann: три"]);
        let said = store.said_since(-100, 0, 4, 1).await.unwrap();
        assert_eq!(lines(said), ["Ann: раз"]);
    }

    #[tokio::test]
    async fn what_was_said_is_searched_by_words_in_any_case() {
        let store = store_with(&[
            "Льоша: НАЗИВАЙ мене Царь",
            "Макс: го в кіно",
            "Трохим: Добре, царь так царь",
            "Льоша: як мене називати?",
        ])
        .await;
        write_down(&store, -200, 1, "Eve: царь").await;
        let words = |words: &[&str]| -> Vec<String> {
            words.iter().map(|word| (*word).to_owned()).collect()
        };

        let search = words(&["назив", "царь"]);
        let found = store.said_with(-100, &search, 4, 10).await.unwrap();
        assert_eq!(
            lines(found),
            ["Льоша: НАЗИВАЙ мене Царь", "Трохим: Добре, царь так царь"]
        );
        // The one that holds both words outweighs the later one.
        let found = store.said_with(-100, &search, 4, 1).await.unwrap();
        assert_eq!(lines(found), ["Льоша: НАЗИВАЙ мене Царь"]);
        // Of equals the later one stays.
        let found = (store.said_with(-100, &words(&["царь"]), 4, 1).await).unwrap();
        assert_eq!(lines(found), ["Трохим: Добре, царь так царь"]);
        let found = (store.said_with(-100, &words(&["море"]), 4, 10).await).unwrap();
        assert!(found.is_empty());
    }

    #[tokio::test]
    async fn the_file_of_a_song_is_kept_replaced_and_forgotten() {
        let store = Store::open(":memory:").await.unwrap();
        assert_eq!(store.song_file("uiK5NT9yQBQ").await.unwrap(), None);

        store.set_song_file("uiK5NT9yQBQ", "one").await.unwrap();
        store.set_song_file("gvLosCvGwic", "other").await.unwrap();
        store.set_song_file("uiK5NT9yQBQ", "two").await.unwrap();
        let kept = store.song_file("uiK5NT9yQBQ").await.unwrap();
        assert_eq!(kept.as_deref(), Some("two"));

        store.forget_song_file("uiK5NT9yQBQ").await.unwrap();
        assert_eq!(store.song_file("uiK5NT9yQBQ").await.unwrap(), None);
        let other = store.song_file("gvLosCvGwic").await.unwrap();
        assert_eq!(other.as_deref(), Some("other"));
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
    async fn a_chat_is_unknown_until_it_asks() {
        let store = Store::open(":memory:").await.unwrap();
        assert_eq!(store.access(-100).await.unwrap(), None);

        assert!(store.request_access(-100, "Group").await.unwrap());

        let access = store.access(-100).await.unwrap().unwrap();
        assert_eq!(
            (access.title.as_str(), access.status),
            ("Group", Status::Pending)
        );
        assert!(access.is_group());
    }

    #[tokio::test]
    async fn asking_twice_records_one_request_and_keeps_the_decision() {
        let store = Store::open(":memory:").await.unwrap();

        assert!(store.request_access(5, "Ann").await.unwrap());
        assert!(store.set_access(5, Status::Denied).await.unwrap());
        assert!(!store.request_access(5, "Ann").await.unwrap());

        let access = store.access(5).await.unwrap().unwrap();
        assert_eq!(access.status, Status::Denied);
        assert!(!access.is_group());
    }

    #[tokio::test]
    async fn a_decision_about_an_unknown_chat_changes_nothing() {
        let store = Store::open(":memory:").await.unwrap();

        assert!(!store.set_access(-100, Status::Allowed).await.unwrap());
        assert!(!store.forget_access(-100).await.unwrap());

        assert_eq!(store.access_list().await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn a_chat_remembers_since_when_it_stands_as_it_does() {
        let store = Store::open(":memory:").await.unwrap();
        let now = || {
            let since_epoch = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            i64::try_from(since_epoch.as_secs()).unwrap()
        };
        store.request_access(-100, "Group").await.unwrap();
        // As if the group had asked an hour ago.
        store
            .connection
            .execute("UPDATE access SET updated_at = updated_at - 3600", ())
            .await
            .unwrap();
        let asked = store.access(-100).await.unwrap().unwrap().since;
        assert!((now() - 3605..=now() - 3595).contains(&asked), "{asked}");

        store.set_access(-100, Status::Allowed).await.unwrap();

        let allowed = store.access(-100).await.unwrap().unwrap().since;
        assert!((now() - 5..=now() + 5).contains(&allowed), "{allowed}");
        assert_eq!(store.access_list().await.unwrap()[0].since, allowed);
    }

    #[tokio::test]
    async fn a_forgotten_chat_is_unknown_again() {
        let store = Store::open(":memory:").await.unwrap();
        store.request_access(-100, "Group").await.unwrap();

        assert!(store.forget_access(-100).await.unwrap());

        assert_eq!(store.access(-100).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_chat_can_be_renamed() {
        let store = Store::open(":memory:").await.unwrap();
        store.request_access(-100, "Old").await.unwrap();

        store.rename_access(-100, "New").await.unwrap();

        assert_eq!(store.access(-100).await.unwrap().unwrap().title, "New");
    }

    #[tokio::test]
    async fn the_list_puts_requests_first_and_groups_before_people() {
        let store = Store::open(":memory:").await.unwrap();
        for (chat_id, title, status) in [
            (5, "Ann", Status::Allowed),
            (-100, "B group", Status::Allowed),
            (-200, "A group", Status::Pending),
            (6, "Bob", Status::Denied),
            (-300, "A group too", Status::Allowed),
        ] {
            store.request_access(chat_id, title).await.unwrap();
            store.set_access(chat_id, status).await.unwrap();
        }

        let list = store.access_list().await.unwrap();

        let order: Vec<i64> = list.iter().map(|access| access.chat_id).collect();
        assert_eq!(order, [-200, -300, -100, 5, 6]);
    }

    #[tokio::test]
    async fn a_group_that_becomes_a_supergroup_keeps_its_access() {
        let store = Store::open(":memory:").await.unwrap();
        store.request_access(-100, "Group").await.unwrap();
        store.set_access(-100, Status::Allowed).await.unwrap();

        store.move_access(-100, -1001).await.unwrap();

        assert_eq!(store.access(-100).await.unwrap(), None);
        let moved = store.access(-1001).await.unwrap().unwrap();
        assert_eq!(
            (moved.title.as_str(), moved.status),
            ("Group", Status::Allowed)
        );
    }

    #[tokio::test]
    async fn groups_the_bot_already_serves_are_allowed_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bot.db");
        let pack = Pack {
            name: "pack".to_owned(),
            owner_id: 5,
        };
        {
            let old = Store::open(&path).await.unwrap();
            old.set_tag_message(-100, &text("hi")).await.unwrap();
            old.set_pack(-200, &pack).await.unwrap();
            old.toggle_playing(-300, 5).await.unwrap();
            // What a database of the version before the access list looks like.
            old.connection
                .execute_batch("DELETE FROM access; PRAGMA user_version = 0")
                .await
                .unwrap();
        }

        let reopened = Store::open(&path).await.unwrap();
        for chat_id in [-100, -200, -300] {
            let access = reopened.access(chat_id).await.unwrap().unwrap();
            assert_eq!(access.status, Status::Allowed, "{chat_id}");
        }
        assert_eq!(reopened.access_list().await.unwrap().len(), 3);

        reopened.forget_access(-100).await.unwrap();
        drop(reopened);
        let again = Store::open(&path).await.unwrap();
        assert_eq!(again.access(-100).await.unwrap(), None);
    }

    fn uno_table(chat_id: i64, code: &str) -> UnoTable {
        UnoTable {
            chat_id,
            code: code.to_owned(),
            thread_id: Some(3),
            message_id: Some(9),
            host_id: Some(5),
            round: 0,
            stage: None,
            heard_at: 100,
        }
    }

    #[tokio::test]
    async fn a_group_has_one_uno_table_the_newest() {
        let store = Store::open(":memory:").await.unwrap();
        assert_eq!(store.uno_table(-1).await.unwrap(), None);
        let first = uno_table(-1, "first");
        let other = UnoTable {
            thread_id: None,
            message_id: None,
            host_id: None,
            ..uno_table(-2, "other")
        };
        store.set_uno_table(&first).await.unwrap();
        store.set_uno_table(&other).await.unwrap();
        assert_eq!(store.uno_table(-1).await.unwrap().as_ref(), Some(&first));
        assert_eq!(store.uno_table_by_code("other").await.unwrap(), Some(other));

        let second = uno_table(-1, "second");
        store.set_uno_table(&second).await.unwrap();
        assert_eq!(store.uno_table(-1).await.unwrap(), Some(second));
        assert_eq!(store.uno_table_by_code("first").await.unwrap(), None);
    }

    #[tokio::test]
    async fn what_is_told_of_an_uno_table_leaves_its_message_alone() {
        let store = Store::open(":memory:").await.unwrap();
        store.set_uno_table(&uno_table(-1, "code")).await.unwrap();
        let stage = Stage::Waiting {
            players: vec!["Оля".to_owned()],
        };
        store.set_uno_message("code", Some(4), 10).await.unwrap();
        store
            .hear_of_uno_table("code", 2, &stage, 200)
            .await
            .unwrap();
        let told = UnoTable {
            thread_id: Some(4),
            message_id: Some(10),
            round: 2,
            stage: Some(stage),
            heard_at: 200,
            ..uno_table(-1, "code")
        };
        assert_eq!(store.uno_table(-1).await.unwrap(), Some(told));

        let told = |round| store.hear_of_uno_table("code", round, &Stage::Closed, 300);
        told(2).await.unwrap();
        let table = store.uno_table(-1).await.unwrap().unwrap();
        assert_eq!((table.message_id, table.round), (Some(10), 2));
        told(3).await.unwrap();
        let table = store.uno_table(-1).await.unwrap().unwrap();
        assert_eq!((table.message_id, table.round), (None, 3));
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
