//! What Telegram tells a Mini App about whoever opened it, and whether it
//! was Telegram who told it: the data is signed with the bot's token.
//! <https://core.telegram.org/bots/webapps#validating-data-received-via-the-mini-app>

use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::Sha256;
use url::form_urlencoded;

/// How long the data serves, in seconds: whoever took hold of old data
/// cannot come in with it.
const LASTS: i64 = 24 * 60 * 60;

/// What the data is checked with. It is made of the bot's token, but the
/// token cannot be read back from it.
#[derive(Clone)]
pub struct Key([u8; 32]);

impl Key {
    pub fn of(token: &str) -> Self {
        Self(sign(b"WebAppData", token.as_bytes()))
    }
}

fn sign(key: &[u8], text: &[u8]) -> [u8; 32] {
    mac(key, text).finalize().into_bytes().into()
}

fn mac(key: &[u8], text: &[u8]) -> Hmac<Sha256> {
    Hmac::<Sha256>::new_from_slice(key)
        .expect("a key of any length will do")
        .chain_update(text)
}

/// What Telegram signs: every field but the signature itself, in order.
fn signed_text(fields: &[(String, String)]) -> String {
    let mut lines: Vec<String> = (fields.iter())
        .filter(|(name, _)| name != "hash")
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    lines.sort_unstable();
    lines.join("\n")
}

/// Who opened the Mini App, and with which link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub user_id: u64,
    pub first_name: String,
    /// What stood after `startapp=` in the link.
    pub start_param: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Invalid {
    /// Not from Telegram, or not for this bot, or changed on the way.
    Forged,
    Expired,
}

/// Reads `init_data` if Telegram signed it less than a day before `now`,
/// given in seconds since 1970.
pub fn check(init_data: &str, key: &Key, now: i64) -> Result<Opened, Invalid> {
    #[derive(Deserialize)]
    struct User {
        id: u64,
        first_name: String,
    }

    let fields: Vec<(String, String)> = form_urlencoded::parse(init_data.as_bytes())
        .into_owned()
        .collect();
    let field = |wanted: &str| {
        let mut found = fields.iter().filter(|(name, _)| name == wanted);
        found.next().map(|(_, value)| value.as_str())
    };

    let hash = field("hash").and_then(from_hex).ok_or(Invalid::Forged)?;
    mac(&key.0, signed_text(&fields).as_bytes())
        .verify_slice(&hash)
        .map_err(|_| Invalid::Forged)?;

    let signed_at: i64 = field("auth_date")
        .and_then(|date| date.parse().ok())
        .ok_or(Invalid::Forged)?;
    if now.saturating_sub(signed_at) > LASTS {
        return Err(Invalid::Expired);
    }
    let user: User = field("user")
        .and_then(|user| serde_json::from_str(user).ok())
        .ok_or(Invalid::Forged)?;
    Ok(Opened {
        user_id: user.id,
        first_name: user.first_name,
        start_param: field("start_param").unwrap_or_default().to_owned(),
    })
}

/// The 32 bytes that 64 hexadecimal digits stand for.
fn from_hex(text: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    if text.len() != 2 * bytes.len() || !text.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    for (place, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * place..2 * place + 2], 16).ok()?;
    }
    Some(bytes)
}

/// Signs `fields` the way Telegram does, for the tests.
#[cfg(test)]
pub fn signed(token: &str, fields: &[(&str, &str)]) -> String {
    use std::fmt::Write as _;

    let owned: Vec<(String, String)> = (fields.iter())
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let hash = sign(&Key::of(token).0, signed_text(&owned).as_bytes());
    let hash = hash.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    });
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .append_pair("hash", &hash)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::{Invalid, Key, Opened, check, signed};

    /// Made for the token `1:test` by another implementation, in Python.
    const GOOD: &str = "user=%7B%22id%22%3A5%2C%22first_name%22%3A%22%D0%9E%D0%BB%D1%8F+%26+%3Cb%3E%22%2C%22language_code%22%3A%22uk%22%7D&chat_instance=-42&chat_type=supergroup&start_param=AAAAAAAAAAAAAAAAAAAAAA&auth_date=1700000000&signature=c2ln-bmF0dXJl_w&hash=fd5043f604160bb65e02eb5ff82a01b6ad0b75b7d2dbc1b3338c212fadb6fb52";
    const SIGNED_AT: i64 = 1_700_000_000;

    #[test]
    fn what_telegram_signed_is_read() {
        assert_eq!(
            check(GOOD, &Key::of("1:test"), SIGNED_AT + 5),
            Ok(Opened {
                user_id: 5,
                first_name: "Оля & <b>".to_owned(),
                start_param: "AAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            })
        );
    }

    #[test]
    fn what_was_changed_is_forged() {
        let key = Key::of("1:test");
        let forged = |data: &str| assert_eq!(check(data, &key, SIGNED_AT), Err(Invalid::Forged));
        forged(&GOOD.replace("%3A5%2C", "%3A6%2C"));
        forged(&GOOD.replace("1700000000", "1700000001"));
        forged(&GOOD.replace("hash=f", "hash=e"));
        forged(&GOOD.replace("&hash=", "&hush="));
        forged(&format!("{GOOD}&extra=1"));
        forged(&format!("user=%7B%22id%22%3A6%7D&{GOOD}"));
        forged(GOOD.split("&hash=").next().unwrap());
        forged("hash=");
        forged("");
    }

    #[test]
    fn data_for_another_bot_is_forged() {
        assert_eq!(
            check(GOOD, &Key::of("1:other"), SIGNED_AT),
            Err(Invalid::Forged)
        );
    }

    #[test]
    fn data_serves_for_a_day() {
        let key = Key::of("1:test");
        assert!(check(GOOD, &key, SIGNED_AT + 24 * 60 * 60).is_ok());
        assert_eq!(
            check(GOOD, &key, SIGNED_AT + 24 * 60 * 60 + 1),
            Err(Invalid::Expired)
        );
    }

    #[test]
    fn signed_data_without_a_person_is_of_no_use() {
        let key = Key::of("1:test");
        let data = signed("1:test", &[("auth_date", "1700000000")]);
        assert_eq!(check(&data, &key, SIGNED_AT), Err(Invalid::Forged));
    }

    #[test]
    fn a_link_without_a_parameter_leaves_it_empty() {
        let user = r#"{"id":5,"first_name":"Ann"}"#;
        let data = signed("1:test", &[("auth_date", "1700000000"), ("user", user)]);
        let opened = check(&data, &Key::of("1:test"), SIGNED_AT).unwrap();
        assert_eq!(opened.start_param, "");
    }
}
