//! The chat's games of chance: "!інфа …", "!хто …", "!сватаємо", "!відповідь …".
//! This module reads them and words the answers; the dice are rolled elsewhere.

use crate::mentions::{Member, escape_html};

/// A game a message asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Game<'a> {
    /// "!інфа завтра сніг": how likely the statement is.
    Chance(&'a str),
    /// "!хто з'їв торт": one member of the chat, for the question if there is one.
    Who(&'a str),
    /// "!сватаємо", "!шиперимо": two members of the chat.
    Pair,
    /// "!відповідь йти на пари?": yes or no.
    Answer,
}

/// Statements and questions longer than this are cut: the answer must fit a message.
const LONGEST: usize = 500;

/// The game `text` starts with, if any.
pub fn parse(text: &str) -> Option<Game<'_>> {
    let text = text.trim_start();
    // A cheap test first: almost no message in a chat is a game.
    if !text.starts_with('!') {
        return None;
    }

    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let rest = rest.trim();
    match word.trim_end_matches([',', ':']).to_lowercase().as_str() {
        "!інфа" | "!инфа" if !rest.is_empty() => Some(Game::Chance(rest)),
        "!хто" | "!кто" => Some(Game::Who(rest)),
        "!сватаємо" | "!шиперимо" | "!сватаем" | "!шиперим" => {
            Some(Game::Pair)
        }
        "!відповідь" | "!ответ" => Some(Game::Answer),
        _ => None,
    }
}

/// The answer to "!інфа": the statement and how likely it is, as plain text.
pub fn chance(statement: &str, percent: u8) -> String {
    let statement = shortened(statement);
    let mut letters = statement.chars();
    let first: String = letters
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    format!("🔮 {first}{} — вірогідність {percent}%", letters.as_str())
}

/// The answer to "!відповідь", as plain text.
pub fn answer(yes: bool) -> &'static str {
    if yes { "🎱 Так" } else { "🎱 Ні" }
}

/// The answer to "!хто", in HTML: the question, if one was asked, and who it is.
pub fn who(question: &str, member: &Member) -> String {
    let (mention, _) = member.mention();
    if question.trim().is_empty() {
        return format!("🎯 {mention}");
    }
    let question = shortened(question);
    format!("🎯 Хто {}? — {mention}", escape_html(&question))
}

/// The answer to "!сватаємо", in HTML.
pub fn pair(first: &Member, second: &Member) -> String {
    format!("💞 {} + {}", first.mention().0, second.mention().0)
}

/// The members who take part in the games: all but those who opted out.
pub fn players(mut members: Vec<Member>, opted_out: &[i64]) -> Vec<Member> {
    members.retain(|member| !opted_out.contains(&member.id));
    members
}

/// Two different players for two rolls: `first` out of all of them, `second`
/// out of the rest. `None` when there are not two players to choose from.
pub fn two(players: &[Member], first: usize, second: usize) -> Option<(&Member, &Member)> {
    // The rest are numbered as if the first one had stepped out of the row.
    let second = if second >= first { second + 1 } else { second };
    Some((players.get(first)?, players.get(second)?))
}

/// What was said, without the punctuation at its end and cut if it runs long.
fn shortened(text: &str) -> String {
    let text = text.trim().trim_end_matches(['?', '!', '.', ',', ' ']);
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Game, answer, chance, pair, parse, players, two, who};
    use crate::mentions::Member;

    fn member(id: i64, username: &str) -> Member {
        Member {
            id,
            username: Some(username.to_owned()),
            first_name: String::new(),
        }
    }

    fn nameless(id: i64, first_name: &str) -> Member {
        Member {
            id,
            username: None,
            first_name: first_name.to_owned(),
        }
    }

    #[test]
    fn games_are_recognized_in_ukrainian_and_russian() {
        for (text, game) in [
            ("!інфа завтра буде сніг", Game::Chance("завтра буде сніг")),
            ("!инфа завтра снег", Game::Chance("завтра снег")),
            ("!Інфа, що Петро прийде?", Game::Chance("що Петро прийде?")),
            ("!ІНФА   сотка", Game::Chance("сотка")),
            ("!хто з'їв торт", Game::Who("з'їв торт")),
            ("!кто съел торт?", Game::Who("съел торт?")),
            ("!хто", Game::Who("")),
            ("!сватаємо", Game::Pair),
            ("!шиперимо", Game::Pair),
            ("!сватаем", Game::Pair),
            ("!шиперим", Game::Pair),
            ("!Сватаємо когось", Game::Pair),
            ("!відповідь йти на пари?", Game::Answer),
            ("!ответ идти?", Game::Answer),
            ("!відповідь", Game::Answer),
        ] {
            assert_eq!(parse(text), Some(game), "{text:?}");
        }
    }

    #[test]
    fn ordinary_messages_are_not_games() {
        for text in [
            "",
            "привіт",
            "!інфа",
            "!інфа   ",
            "інфа завтра буде сніг",
            "инфа сотка",
            "!інформація про завтра",
            "це !інфа сотка",
            "хто з'їв торт",
            "!хтось",
            "! хто",
            "!сватаємось",
            "відповідь так",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_chance_repeats_the_statement_as_a_sentence() {
        assert_eq!(
            chance("завтра буде сніг", 73),
            "🔮 Завтра буде сніг — вірогідність 73%"
        );
        assert_eq!(
            chance("що Петро прийде?!", 0),
            "🔮 Що Петро прийде — вірогідність 0%"
        );
        assert_eq!(chance("їжак", 100), "🔮 Їжак — вірогідність 100%");
    }

    #[test]
    fn a_very_long_statement_is_cut_short() {
        let text = chance(&"а".repeat(5000), 50);
        assert!(text.chars().count() < 600, "{}", text.chars().count());
        assert!(text.ends_with("… — вірогідність 50%"), "{text}");
    }

    #[test]
    fn the_answer_is_yes_or_no() {
        assert_eq!(answer(true), "🎱 Так");
        assert_eq!(answer(false), "🎱 Ні");
    }

    #[test]
    fn who_repeats_the_question_and_mentions_the_member() {
        assert_eq!(
            who("з'їв торт", &member(1, "petro")),
            "🎯 Хто з'їв торт? — @petro"
        );
        assert_eq!(
            who("съел торт?", &member(1, "petro")),
            "🎯 Хто съел торт? — @petro"
        );
        assert_eq!(who("", &member(1, "petro")), "🎯 @petro");
    }

    #[test]
    fn who_cannot_be_used_to_inject_markup() {
        assert_eq!(
            who("<b>головний</b>", &nameless(7, "Olena")),
            "🎯 Хто &lt;b&gt;головний&lt;/b&gt;? — <a href=\"tg://user?id=7\">Olena</a>"
        );
    }

    #[test]
    fn a_pair_mentions_both() {
        assert_eq!(
            pair(&member(1, "petro"), &nameless(7, "Olena")),
            "💞 @petro + <a href=\"tg://user?id=7\">Olena</a>"
        );
    }

    #[test]
    fn those_who_opted_out_do_not_play() {
        let members = vec![member(1, "a"), member(2, "b"), member(3, "c")];
        assert_eq!(
            players(members.clone(), &[2]),
            [member(1, "a"), member(3, "c")]
        );
        assert_eq!(players(members.clone(), &[]), members);
        assert_eq!(players(members, &[1, 2, 3]), []);
    }

    #[test]
    fn two_rolls_never_pick_the_same_player_twice() {
        let all = [member(1, "a"), member(2, "b"), member(3, "c")];
        for (first, second, expected) in [
            (0, 0, (1, 2)),
            (0, 1, (1, 3)),
            (1, 0, (2, 1)),
            (1, 1, (2, 3)),
            (2, 0, (3, 1)),
            (2, 1, (3, 2)),
        ] {
            let (a, b) = two(&all, first, second).unwrap();
            assert_eq!((a.id, b.id), expected, "rolls {first} and {second}");
        }
    }

    #[test]
    fn a_pair_needs_two_players() {
        assert_eq!(two(&[], 0, 0), None);
        assert_eq!(two(&[member(1, "a")], 0, 0), None);
    }
}
