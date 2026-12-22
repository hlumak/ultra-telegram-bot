//! What the UNO web server and the bot say to each other over the loopback.
//!
//! The web server asks and the bot answers. There are two questions: who is
//! this person and may they come in ([`ENTER`]), and here is how the table
//! stands, is it still wanted ([`TABLE`]). The bot asks only whether the web
//! server is up ([`HEALTH`]).

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

/// The header that carries the secret both programs share.
pub const SECRET_HEADER: &str = "x-uno-secret";
pub const ENTER: &str = "/enter";
pub const TABLE: &str = "/table";
pub const HEALTH: &str = "/health";

/// Where the bot listens for the web server, unless told otherwise.
pub const BOT_ADDRESS: &str = "127.0.0.1:7201";
/// Where the web server listens, unless told otherwise.
pub const WEB_ADDRESS: &str = "127.0.0.1:7200";

const SHORTEST_SECRET: usize = 32;
/// 128 random bits in base64 without padding.
const CODE_LENGTH: usize = 22;

/// "Who is this, and may they come in?"
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterRequest {
    /// The code of the table, from the link in the group.
    pub code: String,
    /// What Telegram gave the page, as it is.
    pub init_data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum EnterAnswer {
    Welcome {
        user_id: u64,
        name: String,
        /// Who asked for the table; `None` when they did it anonymously.
        host_id: Option<u64>,
        /// The last round the bot has heard of, 0 for a new table.
        round: u32,
    },
    Refused {
        reason: Refusal,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// What Telegram gave the page is forged or too old: open it anew.
    Expired,
    /// There is no such table, or the group has a newer one.
    UnknownTable,
    NotAMember,
    /// The group may no longer use the bot.
    NotServed,
}

/// "This is how the table stands."
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableReport {
    pub code: String,
    pub round: u32,
    pub stage: Stage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Stage {
    Waiting { players: Vec<String> },
    Playing { players: Vec<String> },
    Finished { places: Vec<Place> },
    Closed,
}

/// How a player ended a game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub place: u32,
    pub name: String,
    /// The cards left in hand; `None` for a player who left the game.
    pub cards: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableAnswer {
    Ok,
    /// The group has a newer table or is no longer served: close this one.
    Gone,
}

/// Reads an address to listen on, and takes only one other machines cannot reach.
///
/// # Errors
/// Says what is wrong with the address.
pub fn loopback(address: &str) -> Result<SocketAddr, String> {
    let parsed: SocketAddr = address
        .trim()
        .parse()
        .map_err(|_| format!("`{address}` is not an address like {WEB_ADDRESS}"))?;
    if parsed.ip().is_loopback() {
        Ok(parsed)
    } else {
        Err(format!(
            "`{address}` can be reached from other machines: use 127.0.0.1"
        ))
    }
}

/// Whether `secret` is long enough not to be guessed.
///
/// # Errors
/// Says what is wrong with the secret.
pub fn check_secret(secret: &str) -> Result<(), String> {
    if secret.len() < SHORTEST_SECRET {
        return Err(format!(
            "the secret must be at least {SHORTEST_SECRET} characters long"
        ));
    }
    Ok(())
}

/// Compares secrets in a time that does not tell how much of one was right.
#[must_use]
pub fn same_secret(given: &[u8], expected: &[u8]) -> bool {
    if given.len() != expected.len() {
        return false;
    }
    let differing = given
        .iter()
        .zip(expected)
        .fold(0, |bits, (one, other)| bits | (one ^ other));
    // Keeps the compiler from leaving the loop at the first difference.
    std::hint::black_box(differing) == 0
}

/// Whether `code` looks like the code of a table. Such a code is also safe
/// as the name of a file and inside a link.
#[must_use]
pub fn is_code(code: &str) -> bool {
    code.len() == CODE_LENGTH
        && code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        BOT_ADDRESS, EnterAnswer, Place, Refusal, Stage, TableAnswer, TableReport, WEB_ADDRESS,
        check_secret, is_code, loopback, same_secret,
    };

    fn written<T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
        value: &T,
    ) -> Value {
        let json = serde_json::to_value(value).unwrap();
        assert_eq!(&serde_json::from_value::<T>(json.clone()).unwrap(), value);
        json
    }

    #[test]
    fn an_answer_reads_back_as_it_was_written() {
        let welcome = EnterAnswer::Welcome {
            user_id: 5,
            name: "Оля".to_owned(),
            host_id: None,
            round: 2,
        };
        assert_eq!(
            written(&welcome),
            json!({"answer": "welcome", "user_id": 5, "name": "Оля", "host_id": null, "round": 2})
        );
        let refused = EnterAnswer::Refused {
            reason: Refusal::NotAMember,
        };
        assert_eq!(
            written(&refused),
            json!({"answer": "refused", "reason": "not_a_member"})
        );
        assert_eq!(written(&TableAnswer::Gone), json!("gone"));
    }

    #[test]
    fn a_report_reads_back_as_it_was_written() {
        let report = |stage| TableReport {
            code: "c".to_owned(),
            round: 1,
            stage,
        };
        let players = vec!["Оля".to_owned()];
        assert_eq!(
            written(&report(Stage::Waiting {
                players: players.clone()
            })),
            json!({"code": "c", "round": 1, "stage": {"is": "waiting", "players": ["Оля"]}})
        );
        assert_eq!(
            written(&report(Stage::Playing { players }))["stage"]["is"],
            "playing"
        );
        let places = vec![Place {
            place: 1,
            name: "Оля".to_owned(),
            cards: None,
        }];
        assert_eq!(
            written(&report(Stage::Finished { places }))["stage"],
            json!({"is": "finished", "places": [{"place": 1, "name": "Оля", "cards": null}]})
        );
        assert_eq!(
            written(&report(Stage::Closed))["stage"],
            json!({"is": "closed"})
        );
    }

    #[test]
    fn only_loopback_addresses_are_taken() {
        for good in [BOT_ADDRESS, WEB_ADDRESS, "127.0.0.1:0", "[::1]:7200"] {
            assert!(loopback(good).is_ok(), "{good}");
        }
        for bad in ["0.0.0.0:7200", "10.0.0.1:7200", "[::]:7200", "7200", ""] {
            assert!(loopback(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_short_secret_is_refused() {
        assert!(check_secret(&"x".repeat(31)).is_err());
        assert!(check_secret(&"x".repeat(32)).is_ok());
    }

    #[test]
    fn only_the_whole_secret_is_the_same() {
        assert!(same_secret(b"secret", b"secret"));
        for wrong in [&b"secreT"[..], b"Secret", b"secre", b"secrets", b""] {
            assert!(!same_secret(wrong, b"secret"), "{wrong:?}");
        }
    }

    #[test]
    fn a_code_is_22_safe_characters() {
        assert!(is_code("AZaz09_-AZaz09_-AZaz09"));
        for bad in [
            "",
            "AZaz09_-AZaz09_-AZaz0",
            "AZaz09_-AZaz09_-AZaz091",
            "../../../../etc/passwd",
            "AZaz09_-AZaz09_-AZaz0ї",
        ] {
            assert!(!is_code(bad), "{bad}");
        }
    }
}
