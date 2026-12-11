//! Settings read from the environment (and from `.env`, loaded in `main`).

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

pub struct Config {
    pub bot_token: String,
    /// `None` when `API_ID`/`API_HASH` are absent: tagging is then switched off.
    pub mtproto: Option<MtprotoConfig>,
    pub data_dir: PathBuf,
    /// Where the bot keeps its own copies of yt-dlp, gallery-dl and ffmpeg.
    pub libs_dir: PathBuf,
    /// A `cookies.txt` for the sites that only serve logged-in users.
    pub cookies_file: Option<PathBuf>,
    /// Whether posts blocked in the bot's region may be fetched through an
    /// outside service, which then sees the links.
    pub third_party_fallback: bool,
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

        Ok(Self {
            bot_token,
            mtproto,
            data_dir: get("DATA_DIR").map_or_else(|| PathBuf::from("data"), PathBuf::from),
            libs_dir: get("LIBS_DIR").map_or_else(|| PathBuf::from("libs"), PathBuf::from),
            cookies_file: get("COOKIES_FILE").map(PathBuf::from),
            third_party_fallback: get("THIRD_PARTY_FALLBACK")
                .is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes" | "on")),
        })
    }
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
        assert!(config.mtproto.is_none());
        assert_eq!(config.data_dir.to_str(), Some("data"));
        assert_eq!(config.libs_dir.to_str(), Some("libs"));
        assert!(config.cookies_file.is_none());
        assert!(!config.third_party_fallback);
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
    fn broken_settings_are_rejected() {
        assert!(config(&[]).is_err());
        assert!(config(&[("BOT_TOKEN", "  ")]).is_err());
        assert!(config(&[("BOT_TOKEN", "1:abc"), ("API_ID", "42")]).is_err());
        assert!(config(&[("BOT_TOKEN", "1:abc"), ("API_ID", "x"), ("API_HASH", "h")]).is_err());
    }

    #[test]
    fn bot_id_is_the_token_prefix() {
        assert_eq!(bot_id_from_token("123456:secret").unwrap(), 123_456);
        assert!(bot_id_from_token("no-colon").is_err());
        assert!(bot_id_from_token("abc:secret").is_err());
    }
}
