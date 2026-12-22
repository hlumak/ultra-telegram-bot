//! The UNO game of the bot: the rules, the tables and the web server that
//! shows them in a Telegram Mini App.

mod bot;
pub mod cards;
mod chat;
pub mod config;
mod files;
mod room;
pub mod rules;
pub mod table;
mod web;

use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio::time::Instant;
use tracing::info;

use crate::bot::Bot;
use crate::config::Config;
use crate::files::Files;
use crate::web::Server;

/// Serves the page and keeps the tables until `stop` resolves.
///
/// # Errors
/// When the folder with the games cannot be used or the listener fails.
pub async fn serve(
    listener: TcpListener,
    config: Config,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let files = Files::open(config.games).await?;
    let tables = files
        .read_all()
        .await
        .context("cannot read the saved games")?;
    let bot = Bot::new(config.bot, config.secret);
    let server = Arc::new(Server::new(bot, files, config.hello_within));

    info!(tables = tables.len(), "saved games are back");
    for table in tables {
        let table = table.restored(Instant::now());
        let code = table.code().to_owned();
        server.room_or(&code, || table);
    }

    let app = web::router(Arc::clone(&server));
    tokio::select! {
        ended = async { axum::serve(listener, app).await } => {
            ended.context("the listener failed")?;
        }
        () = stop => {}
    }
    // Every move is on disk already: the rooms and pages may just go.
    server.stop.cancel();
    server.tasks.close();
    server.tasks.wait().await;
    Ok(())
}
