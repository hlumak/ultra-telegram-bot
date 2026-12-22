//! What the people at a table say to each other. It is kept in memory only,
//! and goes with the table.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use serde::Serialize;
use tokio::time::Instant;

use crate::table::Refused;

/// How many lines somebody who comes in finds there.
const KEPT: usize = 50;
/// The longest line, in characters.
const LONGEST: usize = 200;
/// How many lines one person may say within [`WHILE`].
const AT_ONCE: usize = 5;
const WHILE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub id: u64,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Chat {
    lines: VecDeque<Line>,
    /// When each person said their latest lines.
    said: HashMap<u64, VecDeque<Instant>>,
}

impl Chat {
    /// Takes a line of the person `id`. `None` when there is nothing in it.
    ///
    /// # Errors
    /// When they have said too much at once.
    pub fn say(
        &mut self,
        id: u64,
        name: String,
        text: &str,
        now: Instant,
    ) -> Result<Option<Line>, Refused> {
        let Some(text) = clean(text) else {
            return Ok(None);
        };
        let said = self.said.entry(id).or_default();
        said.retain(|at| now < *at + WHILE);
        if said.len() >= AT_ONCE {
            return Err(Refused::TooFast);
        }
        said.push_back(now);

        let line = Line { id, name, text };
        if self.lines.len() >= KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(line.clone());
        Ok(Some(line))
    }

    /// The lines that are kept, the oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<Line> {
        self.lines.iter().cloned().collect()
    }
}

/// `text` as one line that says something, or `None`.
fn clean(text: &str) -> Option<String> {
    // What cannot be seen but changes how the rest is read. The joiner that
    // makes one emoji out of several is not among them.
    let hidden = |sign: &char| matches!(sign, '\u{200b}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let text: String = (text.chars())
        .filter(|sign| !hidden(sign))
        .map(|sign| if sign.is_control() { ' ' } else { sign })
        .collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    let line: String = words.join(" ").chars().take(LONGEST).collect();
    let line = line.trim_end();
    let blank = |sign| matches!(sign, ' ' | '\u{200d}' | '\u{fe0f}');
    (!line.chars().all(blank)).then(|| line.to_owned())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::Chat;
    use crate::table::Refused;

    const ANN: u64 = 1;
    const BOB: u64 = 2;

    /// What is left of `text`, if anything.
    fn said(text: &str) -> Option<String> {
        let line = Chat::default().say(ANN, "Ann".to_owned(), text, Instant::now());
        line.unwrap().map(|line| line.text)
    }

    #[test]
    fn a_line_is_one_line_of_plain_text() {
        let left = |text| said(text).unwrap();
        assert_eq!(left("Ходи вже!"), "Ходи вже!");
        assert_eq!(
            left("  one\r\n\ttwo\u{2028}\u{a0} three\0 "),
            "one two three"
        );
        // An override would turn around everything after it.
        assert_eq!(left("a\u{202e}b\u{2066}c\u{2069}\u{200b}d"), "abcd");
        assert_eq!(left("<b>&amp;</b>"), "<b>&amp;</b>");
        let family = "👩\u{200d}👩\u{200d}👧 ❤\u{fe0f}";
        assert_eq!(left(family), family);
    }

    #[test]
    fn a_long_line_is_cut_and_an_empty_one_is_no_line() {
        assert_eq!(said(&"ї".repeat(300)).unwrap(), "ї".repeat(200));
        let words = format!("{} tail", "ї".repeat(199));
        assert_eq!(said(&words).unwrap(), "ї".repeat(199));
        for empty in ["", " \n\t ", "\u{202e}\u{200b}", "\u{200d}\u{fe0f}"] {
            assert_eq!(said(empty), None, "{empty:?}");
        }
    }

    #[test]
    fn five_lines_in_ten_seconds_are_enough() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut chat = Chat::default();
        let mut say = |id, text, now| chat.say(id, "Somebody".to_owned(), text, now);
        for second in 0..5 {
            assert!(say(ANN, "hey", at(second)).unwrap().is_some());
        }
        assert_eq!(say(ANN, "hey", at(5)), Err(Refused::TooFast));
        assert_eq!(say(ANN, "hey", at(9)), Err(Refused::TooFast));
        assert_eq!(say(ANN, " ", at(9)), Ok(None), "nothing said is no line");
        assert!(say(BOB, "hey", at(9)).unwrap().is_some());
        // What was refused does not count.
        assert!(say(ANN, "hey", at(10)).unwrap().is_some());
        assert_eq!(say(ANN, "hey", at(10)), Err(Refused::TooFast));
        assert!(say(ANN, "hey", at(11)).unwrap().is_some());
    }

    #[test]
    fn the_last_fifty_lines_are_kept() {
        let mut chat = Chat::default();
        let now = Instant::now();
        for id in 1..=60 {
            let line = chat.say(id, format!("P{id}"), "hey", now).unwrap().unwrap();
            assert_eq!(
                (line.id, line.name.as_str()),
                (id, format!("P{id}").as_str())
            );
            assert_eq!(chat.lines().last(), Some(&line));
        }
        let kept: Vec<u64> = chat.lines().iter().map(|line| line.id).collect();
        assert_eq!(kept, (11..=60).collect::<Vec<_>>());
    }
}
