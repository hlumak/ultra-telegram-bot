//! Settings read from the environment (and from `.env`, loaded in `main`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use uno_link::{BOT_ADDRESS, WEB_ADDRESS, check_secret, loopback};

/// How long a connection may take to say who it is.
const HELLO_WITHIN: Duration = Duration::from_secs(10);

pub struct Config {
    /// Where the bot answers.
    pub bot: SocketAddr,
    /// Where this server listens.
    pub web: SocketAddr,
    pub secret: String,
    /// Where the games are kept.
    pub games: PathBuf,
    pub hello_within: Duration,
}

impl Config {
    /// # Errors
    /// Says which setting is missing or wrong.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let get = |key: &str| lookup(key).filter(|value| !value.trim().is_empty());
        let address = |key: &str, otherwise: &str| {
            let address = get(key).unwrap_or_else(|| otherwise.to_owned());
            loopback(&address)
                .map_err(|error| anyhow!(error))
                .with_context(|| format!("{key} is wrong"))
        };

        let secret = get("UNO_SECRET")
            .context("UNO_SECRET is missing: the bot and this server must have the same one")?
            .trim()
            .to_owned();
        check_secret(&secret)
            .map_err(|error| anyhow!(error))
            .context("UNO_SECRET is wrong")?;
        Ok(Self {
            bot: address("UNO_BOT_ADDR", BOT_ADDRESS)?,
            web: address("UNO_WEB_ADDR", WEB_ADDRESS)?,
            secret,
            games: get("UNO_DATA_DIR").map_or_else(|| PathBuf::from("data/uno"), PathBuf::from),
            hello_within: HELLO_WITHIN,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn config(vars: &[(&str, &str)]) -> anyhow::Result<Config> {
        Config::from_lookup(|key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn the_secret_alone_is_enough() {
        let config = config(&[("UNO_SECRET", SECRET)]).unwrap();
        assert_eq!(config.bot.to_string(), "127.0.0.1:7201");
        assert_eq!(config.web.to_string(), "127.0.0.1:7200");
        assert_eq!(config.games.to_str(), Some("data/uno"));
        assert_eq!(config.secret, SECRET);
    }

    #[test]
    fn everything_can_be_set() {
        let config = config(&[
            ("UNO_SECRET", SECRET),
            ("UNO_BOT_ADDR", " 127.0.0.1:1 "),
            ("UNO_WEB_ADDR", "[::1]:2"),
            ("UNO_DATA_DIR", "/var/lib/uno"),
        ])
        .unwrap();
        assert_eq!(config.bot.to_string(), "127.0.0.1:1");
        assert_eq!(config.web.to_string(), "[::1]:2");
        assert_eq!(config.games.to_str(), Some("/var/lib/uno"));
    }

    #[test]
    fn broken_settings_are_named() {
        let error = |vars: &[(&str, &str)]| format!("{:#}", config(vars).err().unwrap());
        assert!(error(&[]).contains("UNO_SECRET"));
        assert!(error(&[("UNO_SECRET", "short")]).contains("UNO_SECRET"));
        assert!(!error(&[("UNO_SECRET", "short")]).contains("short"));
        let open = [("UNO_SECRET", SECRET), ("UNO_WEB_ADDR", "0.0.0.0:7200")];
        assert!(error(&open).contains("UNO_WEB_ADDR"));
        let far = [("UNO_SECRET", SECRET), ("UNO_BOT_ADDR", "10.0.0.1:7201")];
        assert!(error(&far).contains("UNO_BOT_ADDR"));
    }
}
