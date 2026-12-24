//! A multitool Telegram bot for group chats: tags everyone, removes stray reply
//! keyboards, turns `TikTok`, Instagram and Pinterest links into videos and photos,
//! finds songs by name and sends them as audio,
//! converts the money mentioned in a chat, and is built to have more tools added under `handlers/`.

mod app;
mod command;
mod config;
mod downloader;
mod drawings;
mod ears;
mod frames;
mod games;
mod handlers;
mod init_data;
mod link;
mod llm;
mod media_links;
mod members;
mod mentions;
mod money;
mod music;
mod pictures;
mod quote;
mod quoted;
mod rates;
mod soundcloud;
mod store;
mod tag_message;
mod telegram;
#[cfg(test)]
mod testing;
mod texts;
mod trokhym;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use frankenstein::AsyncTelegramApi;
use frankenstein::methods::{GetUpdatesParams, SetMyCommandsParams};
use frankenstein::types::AllowedUpdate;
use frankenstein::updates::UpdateContent;
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use crate::app::App;
use crate::command::Command;
use crate::config::{Config, bot_id_from_token};
use crate::downloader::{Downloader, Settings};
use crate::ears::Ears;
use crate::handlers::uno::Uno;
use crate::handlers::{admin, talk};
use crate::llm::Llm;
use crate::members::Members;
use crate::rates::Rates;
use crate::store::Store;
use crate::telegram::Bot;

/// Seconds Telegram holds a `getUpdates` request open while there is nothing new.
const LONG_POLL_SECS: u32 = 50;
const RETRY_DELAY: Duration = Duration::from_secs(5);

/// Threads for what cannot be awaited: reading the files being uploaded and
/// looking up addresses. They come and go with the work.
const MAX_HELPER_THREADS: usize = 4;

fn main() -> Result<()> {
    // One thread is plenty. The bot itself only waits on the network; the
    // heavy lifting is done by the download tools, which are other processes.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(MAX_HELPER_THREADS)
        .thread_keep_alive(Duration::from_secs(2))
        .build()
        .context("cannot start the async runtime")?
        .block_on(run())
}

async fn run() -> Result<()> {
    // The token lives in a git-ignored `.env` file, never in the source.
    // Variables already set in the environment take precedence.
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,yt_dlp=error".into()),
        )
        .init();

    let config = Config::from_env()?;
    let (app, uno_link) = start(&config).await?;
    let app = Arc::new(app);
    let link = uno_link.map(|listener| link::listen(Arc::clone(&app), listener));
    talk::recall(&app).await;
    let tidying = tokio::spawn(talk::tidy_daily(Arc::clone(&app)));
    info!("running as @{}", app.bot_username);

    poll(&app).await;

    info!("shutting down");
    // It holds on to the bot, which is to be taken apart below.
    tidying.abort();
    let _ = tidying.await;
    if let Some(link) = link {
        link.stop().await;
    }
    if let Some(members) = Arc::into_inner(app).and_then(|app| app.members) {
        members.shutdown().await;
    }
    Ok(())
}

/// Connects everything the bot needs before it starts answering. With the
/// game of UNO comes the listener its web server is to be answered through.
async fn start(config: &Config) -> Result<(App, Option<TcpListener>)> {
    let api = config
        .bot_api_url
        .as_deref()
        .unwrap_or("https://api.telegram.org");
    let bot = Bot::new(format!("{api}/bot{}", config.bot_token));
    let me = bot
        .get_me()
        .await
        .context("getMe failed: check BOT_TOKEN and the network")?
        .result;

    tokio::fs::create_dir_all(&config.data_dir)
        .await
        .with_context(|| format!("cannot create {}", config.data_dir.display()))?;
    let store = Store::open(config.data_dir.join("bot.db")).await?;

    let members = if let Some(mtproto) = &config.mtproto {
        // One session file per bot, so switching tokens never reuses a stale login.
        let bot_id = bot_id_from_token(&config.bot_token)?;
        let session = config.data_dir.join(format!("session-{bot_id}.db"));
        Some(Members::connect(mtproto, &config.bot_token, &session).await?)
    } else {
        warn!("API_ID/API_HASH are not set: /tag_all is switched off");
        None
    };

    let settings = Settings {
        libs_dir: config.libs_dir.clone(),
        work_dir: config.data_dir.join("downloads"),
        cookies: config.cookies_file.clone(),
        max_downloads: config
            .max_downloads
            .unwrap_or_else(downloader::default_concurrency),
        third_party_fallback: config.third_party_fallback,
        music_proxy: config.music_proxy.clone(),
    };
    let downloader = match Downloader::install(settings).await {
        Ok(downloader) => Some(downloader),
        Err(error) => {
            warn!("downloads are switched off: {error:#}");
            None
        }
    };

    let (uno, uno_link) = play_uno(config).await.unzip();

    let commands = SetMyCommandsParams::builder()
        .commands(Command::menu(uno.is_some()))
        .build();
    if let Err(error) = bot.set_my_commands(&commands).await {
        warn!("could not register the command menu: {error}");
    }

    let rates = Rates::new(bot.http(), rates::COINBASE.to_owned());

    if let Some(admin_id) = config.admin_id {
        admin::list_command(&bot, admin_id, uno.is_some()).await;
    } else {
        warn!("ADMIN_ID is not set: the bot is open to everyone");
    }

    let llm = config.llm.as_ref().map(|llm| {
        Llm::new(
            bot.http(),
            llm.api_url.clone(),
            llm.api_key.clone(),
            llm.model.clone(),
        )
    });
    if let Some(llm) = &llm {
        info!("Трохим talks through {}", llm.model());
    } else {
        info!("LLM_API_KEY is not set: Трохим is switched off");
    }
    let ears = (config.stt.as_ref()).map(|stt| {
        Ears::new(
            bot.http(),
            stt.api_url.clone(),
            stt.api_key.clone(),
            stt.model.clone(),
        )
    });
    if let Some(ears) = &ears {
        info!("Трохим hears voice messages through {}", ears.model());
    }

    let app = App::new(
        bot,
        me.id,
        me.username.unwrap_or_default(),
        store,
        members,
        downloader,
        rates,
    )
    .owned_by(config.admin_id)
    .talking_through(llm)
    .hearing_through(ears)
    .playing_uno(uno);
    Ok((app, uno_link))
}

/// Gets ready for the game of UNO, if it is set up. The rest of the bot
/// works without it, so trouble here only switches the game off.
async fn play_uno(config: &Config) -> Option<(Uno, TcpListener)> {
    let Some(uno) = &config.uno else {
        info!("UNO_APP is not set: there is no game of UNO");
        return None;
    };
    match TcpListener::bind(uno.bot_address).await {
        Ok(listener) => {
            info!("the UNO web server is answered on {}", uno.bot_address);
            Some((Uno::new(uno, &config.bot_token), listener))
        }
        Err(error) => {
            warn!(
                "UNO is switched off: cannot listen on {}: {error}",
                uno.bot_address
            );
            None
        }
    }
}

/// Long-polls for messages and button presses and handles each one in its own task, until a
/// shutdown signal arrives; then lets the handlers already running finish.
async fn poll(app: &Arc<App>) {
    let mut params = GetUpdatesParams::builder()
        .timeout(LONG_POLL_SECS)
        .allowed_updates(vec![
            AllowedUpdate::Message,
            // A name added to a message calls Трохим as well.
            AllowedUpdate::EditedMessage,
            AllowedUpdate::CallbackQuery,
            // Being removed from a group is only told reliably this way.
            AllowedUpdate::MyChatMember,
        ])
        .maybe_offset(offset_past_backlog(&app.bot).await)
        .build();
    let mut handlers = JoinSet::new();
    let mut shutdown = std::pin::pin!(shutdown_signal());

    loop {
        let result = tokio::select! {
            () = &mut shutdown => break,
            result = app.bot.get_updates(&params) => result,
        };
        // Reap the handlers that finished since the last round.
        while handlers.try_join_next().is_some() {}

        let updates = match result {
            Ok(response) => response.result,
            Err(error) => {
                error!("getUpdates failed: {error}");
                tokio::select! {
                    () = &mut shutdown => break,
                    () = tokio::time::sleep(RETRY_DELAY) => continue,
                }
            }
        };

        for update in updates {
            params.offset = Some(i64::from(update.update_id) + 1);
            let app = Arc::clone(app);
            match update.content {
                UpdateContent::Message(message) => {
                    handlers.spawn(async move { app.handle(*message).await });
                }
                UpdateContent::EditedMessage(message) => {
                    handlers.spawn(async move { app.handle_edit(*message).await });
                }
                UpdateContent::CallbackQuery(query) => {
                    handlers.spawn(async move { app.handle_callback(*query).await });
                }
                UpdateContent::MyChatMember(update) => {
                    handlers.spawn(async move { app.handle_membership(update).await });
                }
                _ => {}
            }
        }
    }

    while handlers.join_next().await.is_some() {}
}

/// Skips whatever piled up while the bot was offline, so that a restart does
/// not replay hours-old commands. Returns the offset to start polling from.
async fn offset_past_backlog(bot: &Bot) -> Option<i64> {
    let newest = GetUpdatesParams::builder().offset(-1).timeout(0).build();
    match bot.get_updates(&newest).await {
        Ok(response) => response
            .result
            .last()
            .map(|update| i64::from(update.update_id) + 1),
        Err(error) => {
            warn!("could not skip the backlog: {error}");
            None
        }
    }
}

/// Resolves on Ctrl+C or, on Unix, on SIGTERM.
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
