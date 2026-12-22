//! The games on disk: one file per table, replaced whole after every move,
//! so that a restart loses nothing.

use std::path::PathBuf;

use anyhow::{Context, Result};
use tokio::fs;
use tracing::error;
use uno_link::is_code;

use crate::table::Table;

pub struct Files {
    folder: PathBuf,
}

impl Files {
    pub async fn open(folder: PathBuf) -> Result<Self> {
        fs::create_dir_all(&folder)
            .await
            .with_context(|| format!("cannot create {}", folder.display()))?;
        Ok(Self { folder })
    }

    /// Every table there is. A file that cannot be read is left where it is
    /// and does not stand in the way of the others.
    pub async fn read_all(&self) -> Result<Vec<Table>> {
        let mut tables = Vec::new();
        let mut entries = fs::read_dir(&self.folder).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let table = async {
                let table: Table = serde_json::from_slice(&fs::read(&path).await?)?;
                anyhow::ensure!(is_code(table.code()), "the code of the table is unusable");
                Ok(table)
            };
            match table.await {
                Ok(table) => tables.push(table),
                Err(error) => error!("cannot read the game in {}: {error:#}", path.display()),
            }
        }
        Ok(tables)
    }

    pub async fn save(&self, table: &Table) -> Result<()> {
        let draft = self.folder.join(format!("{}.new", table.code()));
        fs::write(&draft, serde_json::to_vec(table)?).await?;
        fs::rename(&draft, self.path(table.code())).await?;
        Ok(())
    }

    pub async fn remove(&self, code: &str) -> Result<()> {
        fs::remove_file(self.path(code)).await?;
        Ok(())
    }

    fn path(&self, code: &str) -> PathBuf {
        self.folder.join(format!("{code}.json"))
    }
}
