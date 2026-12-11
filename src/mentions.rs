//! Builds the "mention everyone" messages.

use std::borrow::Cow;

/// Telegram's limit on message length, counted in UTF-16 code units of the visible text.
const MAX_MESSAGE_UNITS: usize = 4096;
/// Entities past the hundredth in one message are dropped, and with them the mention.
const MAX_MENTIONS_PER_MESSAGE: usize = 100;
/// Shown for a member whose first name is empty, so the link still has something to hold.
const NAMELESS: &str = "👤";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: i64,
    pub username: Option<String>,
    pub first_name: String,
}

impl Member {
    /// Returns the mention as HTML and the length of its visible text in UTF-16 units.
    pub fn mention(&self) -> (String, usize) {
        if let Some(username) = &self.username {
            let html = format!("@{username}");
            let units = html.encode_utf16().count();
            return (html, units);
        }

        let name = match self.first_name.trim() {
            "" => NAMELESS,
            name => name,
        };
        let html = format!(
            "<a href=\"tg://user?id={}\">{}</a>",
            self.id,
            escape_html(name)
        );
        (html, name.encode_utf16().count())
    }
}

/// Splits the mentions of `members` into as few HTML messages as Telegram allows.
pub fn chunks(members: &[Member]) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut units = 0;
    let mut mentions = 0;

    for member in members {
        let (html, mention_units) = member.mention();
        // One extra unit for the space that separates it from the previous mention.
        let fits =
            units + 1 + mention_units <= MAX_MESSAGE_UNITS && mentions < MAX_MENTIONS_PER_MESSAGE;

        if !current.is_empty() && !fits {
            chunks.push(std::mem::take(&mut current));
            units = 0;
            mentions = 0;
        }
        if !current.is_empty() {
            current.push(' ');
            units += 1;
        }
        current.push_str(&html);
        units += mention_units;
        mentions += 1;
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Escapes the three characters Telegram's HTML mode treats specially.
pub fn escape_html(text: &str) -> Cow<'_, str> {
    if !text.contains(['&', '<', '>']) {
        return Cow::Borrowed(text);
    }

    let mut escaped = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    Cow::Owned(escaped)
}

#[cfg(test)]
mod tests {
    use super::{MAX_MENTIONS_PER_MESSAGE, MAX_MESSAGE_UNITS, Member, chunks, escape_html};

    fn with_username(id: i64, username: &str) -> Member {
        Member {
            id,
            username: Some(username.to_owned()),
            first_name: "Name".to_owned(),
        }
    }

    fn without_username(id: i64, first_name: &str) -> Member {
        Member {
            id,
            username: None,
            first_name: first_name.to_owned(),
        }
    }

    #[test]
    fn usernames_and_links_are_joined_with_spaces() {
        let members = [with_username(1, "anna"), without_username(2, "Борис")];
        assert_eq!(
            chunks(&members),
            ["@anna <a href=\"tg://user?id=2\">Борис</a>"]
        );
    }

    #[test]
    fn names_are_html_escaped() {
        let members = [without_username(7, "<b>Tom & Jerry</b>")];
        assert_eq!(
            chunks(&members),
            ["<a href=\"tg://user?id=7\">&lt;b&gt;Tom &amp; Jerry&lt;/b&gt;</a>"]
        );
        assert_eq!(escape_html("plain"), "plain");
    }

    #[test]
    fn an_empty_name_still_gets_a_clickable_mention() {
        let members = [without_username(9, "  ")];
        assert_eq!(chunks(&members), ["<a href=\"tg://user?id=9\">👤</a>"]);
    }

    #[test]
    fn no_members_means_no_messages() {
        assert_eq!(chunks(&[]), Vec::<String>::new());
    }

    #[test]
    fn a_message_holds_a_limited_number_of_mentions() {
        let members: Vec<_> = (0..250).map(|id| with_username(id, "user")).collect();
        let chunks = chunks(&members);

        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].matches('@').count(), MAX_MENTIONS_PER_MESSAGE);
        assert_eq!(chunks[2].matches('@').count(), 50);
    }

    #[test]
    fn a_message_never_exceeds_the_length_limit() {
        // 90 members with 60-unit names: 100 of them would not fit in 4096 units.
        let name = "я".repeat(60);
        let members: Vec<_> = (0..90).map(|id| without_username(id, &name)).collect();
        let chunks = chunks(&members);

        assert_eq!(chunks.len(), 2);
        for chunk in &chunks {
            let visible = chunk.matches("</a>").count() * 60 + chunk.matches("</a> ").count();
            assert!(visible <= MAX_MESSAGE_UNITS, "{visible}");
        }
        let total: usize = chunks.iter().map(|c| c.matches("</a>").count()).sum();
        assert_eq!(total, 90);
    }
}
