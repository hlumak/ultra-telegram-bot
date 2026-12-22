//! Settings read from the environment (and from `.env`, loaded in `main`).

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};
use uno_link::{BOT_ADDRESS, WEB_ADDRESS, check_secret, loopback};

use crate::{ears, llm};

pub struct Config {
    pub bot_token: String,
    /// Where the Bot API is, when it is not Telegram's own: a self-hosted
    /// `telegram-bot-api` server, or the mock that `bench/bench.py` runs.
    pub bot_api_url: Option<String>,
    /// `None` when `API_ID`/`API_HASH` are absent: tagging is then switched off.
    pub mtproto: Option<MtprotoConfig>,
    pub data_dir: PathBuf,
    /// Where the bot keeps its own copies of yt-dlp, gallery-dl and ffmpeg.
    pub libs_dir: PathBuf,
    /// A `cookies.txt` for the sites that only serve logged-in users.
    pub cookies_file: Option<PathBuf>,
    /// How many downloads may run at once; `None` leaves it to the machine's size.
    pub max_downloads: Option<u32>,
    /// Whether posts blocked in the bot's region may be fetched through an
    /// outside service, which then sees the links.
    pub third_party_fallback: bool,
    /// A proxy to fetch songs through, for servers `YouTube` turns away.
    pub music_proxy: Option<String>,
    /// The owner's numeric Telegram id. `None` leaves the bot open to everyone.
    pub admin_id: Option<u64>,
    /// `None` when `LLM_API_KEY` is absent: Трохим then does not exist.
    pub llm: Option<LlmConfig>,
    /// `None` when `STT_API_KEY` is absent: Трохим then hears no voice messages.
    pub stt: Option<SttConfig>,
    /// `None` when `UNO_APP` is absent: there is no game then.
    pub uno: Option<UnoConfig>,
}

/// The UNO game: a Mini App served by the `ultra-uno` program next to the bot.
#[derive(Debug)]
pub struct UnoConfig {
    /// The short name the Mini App was given when it was made.
    pub app: String,
    /// What the bot and the web server know each other by.
    pub secret: String,
    /// Where the bot listens for the web server.
    pub bot_address: SocketAddr,
    /// Where the web server is.
    pub web_address: SocketAddr,
}

/// The model that speaks for Трохим and how to reach it.
pub struct LlmConfig {
    pub api_key: String,
    pub model: String,
    /// Where the Messages API is, without a trailing slash.
    pub api_url: String,
}

/// The service that turns voice messages into text and how to reach it.
pub struct SttConfig {
    pub api_key: String,
    pub model: String,
    /// Where the transcription API is, without a trailing slash.
    pub api_url: String,
}

pub struct MtprotoConfig {
    pub api_id: i32,
    pub api_hash: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());

        let bot_token = get("BOT_TOKEN")
            .context("BOT_TOKEN is missing: put the token from @BotFather in .env")?;

        let mtproto = match (get("API_ID"), get("API_HASH")) {
            (Some(api_id), Some(api_hash)) => Some(MtprotoConfig {
                api_id: api_id.trim().parse().context("API_ID must be a number")?,
                api_hash,
            }),
            (None, None) => None,
            _ => bail!("API_ID and API_HASH must be set together"),
        };

        let max_downloads = match get("MAX_DOWNLOADS") {
            Some(count) => match count.trim().parse() {
                Ok(count) if count > 0 => Some(count),
                _ => bail!("MAX_DOWNLOADS must be a number, 1 or more"),
            },
            None => None,
        };

        let admin_id = get("ADMIN_ID")
            .map(|id| id.trim().parse())
            .transpose()
            .context("ADMIN_ID must be a number: your numeric Telegram id, not a username")?;

        let llm = get("LLM_API_KEY").map(|key| LlmConfig {
            api_key: key.trim().to_owned(),
            model: get("LLM_MODEL").map_or_else(
                || llm::DEFAULT_MODEL.to_owned(),
                |model| model.trim().to_owned(),
            ),
            api_url: get("LLM_API_URL").map_or_else(
                || llm::ANTHROPIC.to_owned(),
                |url| url.trim().trim_end_matches('/').to_owned(),
            ),
        });

        let stt = get("STT_API_KEY").map(|key| SttConfig {
            api_key: key.trim().to_owned(),
            model: get("STT_MODEL").map_or_else(
                || ears::DEFAULT_MODEL.to_owned(),
                |model| model.trim().to_owned(),
            ),
            api_url: get("STT_API_URL").map_or_else(
                || ears::GROQ.to_owned(),
                |url| url.trim().trim_end_matches('/').to_owned(),
            ),
        });

        let uno = get("UNO_APP").map(|app| uno(app.trim(), get)).transpose()?;

        Ok(Self {
            bot_token,
            bot_api_url: get("BOT_API_URL").map(|url| url.trim().trim_end_matches('/').to_owned()),
            mtproto,
            data_dir: get("DATA_DIR").map_or_else(|| PathBuf::from("data"), PathBuf::from),
            libs_dir: get("LIBS_DIR").map_or_else(|| PathBuf::from("libs"), PathBuf::from),
            cookies_file: get("COOKIES_FILE").map(PathBuf::from),
            max_downloads,
            third_party_fallback: get("THIRD_PARTY_FALLBACK")
                .is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes" | "on")),
            music_proxy: get("MUSIC_PROXY").map(|proxy| proxy.trim().to_owned()),
            admin_id,
            llm,
            stt,
            uno,
        })
    }
}

fn uno(app: &str, get: impl Fn(&str) -> Option<String>) -> Result<UnoConfig> {
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !app.chars().all(is_name) {
        bail!("UNO_APP must be the short name of the Mini App, not a link to it");
    }
    let secret = get("UNO_SECRET")
        .context("UNO_SECRET is missing: the bot and ultra-uno must have the same one")?
        .trim()
        .to_owned();
    check_secret(&secret)
        .map_err(|error| anyhow!(error))
        .context("UNO_SECRET is wrong")?;
    let address = |key: &str, otherwise: &str| {
        let address = get(key).unwrap_or_else(|| otherwise.to_owned());
        loopback(&address)
            .map_err(|error| anyhow!(error))
            .with_context(|| format!("{key} is wrong"))
    };
    Ok(UnoConfig {
        app: app.to_owned(),
        secret,
        bot_address: address("UNO_BOT_ADDR", BOT_ADDRESS)?,
        web_address: address("UNO_WEB_ADDR", WEB_ADDRESS)?,
    })
}

/// The numeric bot id that prefixes every bot token (`<id>:<secret>`).
pub fn bot_id_from_token(token: &str) -> Result<u64> {
    token
        .split_once(':')
        .and_then(|(id, _)| id.parse().ok())
        .context("BOT_TOKEN does not look like `<id>:<secret>`")
}

#[cfg(test)]
mod tests {
    use super::{Config, bot_id_from_token};

    fn config(vars: &[(&str, &str)]) -> anyhow::Result<Config> {
        Config::from_lookup(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn token_alone_is_enough() {
        let config = config(&[("BOT_TOKEN", "1:abc")]).unwrap();
        assert_eq!(config.bot_token, "1:abc");
        assert!(config.bot_api_url.is_none());
        assert!(config.mtproto.is_none());
        assert_eq!(config.data_dir.to_str(), Some("data"));
        assert_eq!(config.libs_dir.to_str(), Some("libs"));
        assert!(config.cookies_file.is_none());
        assert!(config.max_downloads.is_none());
        assert!(!config.third_party_fallback);
        assert!(config.music_proxy.is_none());
        assert!(config.admin_id.is_none());
        assert!(config.llm.is_none());
        assert!(config.stt.is_none());
    }

    #[test]
    fn mtproto_credentials_are_parsed() {
        let config = config(&[
            ("BOT_TOKEN", "1:abc"),
            ("API_ID", " 42 "),
            ("API_HASH", "hash"),
        ])
        .unwrap();
        let mtproto = config.mtproto.unwrap();
        assert_eq!(mtproto.api_id, 42);
        assert_eq!(mtproto.api_hash, "hash");
    }

    #[test]
    fn the_bot_api_address_loses_its_trailing_slash() {
        let config = config(&[
            ("BOT_TOKEN", "1:abc"),
            ("BOT_API_URL", " http://127.0.0.1:8081/ "),
        ])
        .unwrap();
        assert_eq!(config.bot_api_url.as_deref(), Some("http://127.0.0.1:8081"));
    }

    #[test]
    fn the_number_of_downloads_at_once_can_be_set() {
        let config = config(&[("BOT_TOKEN", "1:abc"), ("MAX_DOWNLOADS", " 2 ")]).unwrap();
        assert_eq!(config.max_downloads, Some(2));
    }

    #[test]
    fn broken_settings_are_rejected() {
        assert!(config(&[]).is_err());
        assert!(config(&[("BOT_TOKEN", "  ")]).is_err());
        assert!(config(&[("BOT_TOKEN", "1:abc"), ("API_ID", "42")]).is_err());
        assert!(config(&[("BOT_TOKEN", "1:abc"), ("API_ID", "x"), ("API_HASH", "h")]).is_err());
        assert!(config(&[("BOT_TOKEN", "1:abc"), ("MAX_DOWNLOADS", "0")]).is_err());
        assert!(config(&[("BOT_TOKEN", "1:abc"), ("MAX_DOWNLOADS", "many")]).is_err());
    }

    #[test]
    fn the_admin_is_optional() {
        assert_eq!(config(&[("BOT_TOKEN", "1:a")]).unwrap().admin_id, None);
    }

    #[test]
    fn the_admin_is_read_as_a_number() {
        let config = config(&[("BOT_TOKEN", "1:a"), ("ADMIN_ID", " 42 ")]).unwrap();
        assert_eq!(config.admin_id, Some(42));
    }

    #[test]
    fn an_admin_that_is_not_a_number_is_refused() {
        let error = config(&[("BOT_TOKEN", "1:a"), ("ADMIN_ID", "@v_hlumak")])
            .err()
            .unwrap();
        assert!(error.to_string().contains("ADMIN_ID"), "{error}");
    }

    #[test]
    fn without_a_key_there_is_no_llm() {
        assert!(config(&[("BOT_TOKEN", "1:a")]).unwrap().llm.is_none());
        // A model without a key is not enough to talk.
        let config = config(&[("BOT_TOKEN", "1:a"), ("LLM_MODEL", "claude-opus-5-5")]).unwrap();
        assert!(config.llm.is_none());
    }

    #[test]
    fn a_key_alone_takes_the_default_model_and_address() {
        let config = config(&[("BOT_TOKEN", "1:a"), ("LLM_API_KEY", " sk-1 ")]).unwrap();
        let llm = config.llm.unwrap();
        assert_eq!(llm.api_key, "sk-1");
        assert_eq!(llm.model, "claude-haiku-5-5");
        assert_eq!(llm.api_url, "https://api.anthropic.com");
    }

    #[test]
    fn the_model_and_address_can_be_set() {
        let config = config(&[
            ("BOT_TOKEN", "1:a"),
            ("LLM_API_KEY", "sk-1"),
            ("LLM_MODEL", " claude-opus-5-5 "),
            ("LLM_API_URL", "http://127.0.0.1:9000/"),
        ])
        .unwrap();
        let llm = config.llm.unwrap();
        assert_eq!(llm.model, "claude-opus-5-5");
        assert_eq!(llm.api_url, "http://127.0.0.1:9000");
    }

    #[test]
    fn without_a_key_he_hears_nothing() {
        assert!(config(&[("BOT_TOKEN", "1:a")]).unwrap().stt.is_none());
        // Neither a model nor the key of the model that speaks is enough.
        let config = config(&[
            ("BOT_TOKEN", "1:a"),
            ("STT_MODEL", "whisper-large-v3-turbo"),
            ("LLM_API_KEY", "sk-1"),
        ])
        .unwrap();
        assert!(config.stt.is_none());
    }

    #[test]
    fn a_key_alone_takes_the_default_ears() {
        let config = config(&[("BOT_TOKEN", "1:a"), ("STT_API_KEY", " gsk-1 ")]).unwrap();
        let stt = config.stt.unwrap();
        assert_eq!(stt.api_key, "gsk-1");
        assert_eq!(stt.model, "whisper-large-v3");
        assert_eq!(stt.api_url, "https://api.groq.com/openai/v1");
    }

    #[test]
    fn the_model_that_listens_and_its_address_can_be_set() {
        let config = config(&[
            ("BOT_TOKEN", "1:a"),
            ("STT_API_KEY", "gsk-1"),
            ("STT_MODEL", " whisper-large-v3-turbo "),
            ("STT_API_URL", " http://127.0.0.1:9000/v1/ "),
        ])
        .unwrap();
        let stt = config.stt.unwrap();
        assert_eq!(stt.model, "whisper-large-v3-turbo");
        assert_eq!(stt.api_url, "http://127.0.0.1:9000/v1");
    }

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn without_an_app_there_is_no_uno() {
        assert!(config(&[("BOT_TOKEN", "1:a")]).unwrap().uno.is_none());
        // The web server reads the same file: its settings alone start nothing here.
        let config = config(&[("BOT_TOKEN", "1:a"), ("UNO_SECRET", SECRET)]).unwrap();
        assert!(config.uno.is_none());
    }

    #[test]
    fn uno_needs_an_app_and_a_secret() {
        let config = config(&[
            ("BOT_TOKEN", "1:a"),
            ("UNO_APP", " uno "),
            ("UNO_SECRET", SECRET),
            ("UNO_BOT_ADDR", "127.0.0.1:1"),
        ])
        .unwrap();
        let uno = config.uno.unwrap();
        assert_eq!((uno.app.as_str(), uno.secret.as_str()), ("uno", SECRET));
        assert_eq!(uno.bot_address.to_string(), "127.0.0.1:1");
        assert_eq!(uno.web_address.to_string(), "127.0.0.1:7200");
    }

    #[test]
    fn broken_uno_settings_are_named() {
        let error = |vars: &[(&str, &str)]| {
            let vars = [&[("BOT_TOKEN", "1:a")], vars].concat();
            format!("{:#}", config(&vars).err().unwrap())
        };
        assert!(error(&[("UNO_APP", "uno")]).contains("UNO_SECRET"));
        let short = error(&[("UNO_APP", "uno"), ("UNO_SECRET", "short")]);
        assert!(short.contains("UNO_SECRET"), "{short}");
        let link = error(&[("UNO_APP", "t.me/bot/uno"), ("UNO_SECRET", SECRET)]);
        assert!(link.contains("UNO_APP"), "{link}");
        let open = error(&[
            ("UNO_APP", "uno"),
            ("UNO_SECRET", SECRET),
            ("UNO_BOT_ADDR", "0.0.0.0:1"),
        ]);
        assert!(open.contains("UNO_BOT_ADDR"), "{open}");
    }

    #[test]
    fn bot_id_is_the_token_prefix() {
        assert_eq!(bot_id_from_token("123456:secret").unwrap(), 123_456);
        assert!(bot_id_from_token("no-colon").is_err());
        assert!(bot_id_from_token("abc:secret").is_err());
    }
}
