//! Turns message text into one of the bot's commands.

use frankenstein::types::BotCommand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Start,
    About,
    RemoveKeyboard,
    TagAll { with_message: bool },
    SetTagMessage,
    Download,
}

/// The commands shown in Telegram's `/` menu, with their descriptions.
const MENU: [(&str, &str); 6] = [
    ("tag_all", "Тегнути всіх учасників групи"),
    ("tag_all_without_msg", "Тегнути всіх без повідомлення"),
    ("set_tag_msg", "Змінити повідомлення для тегування"),
    ("rmkb", "Прибрати клавіатуру іншого бота"),
    ("dl", "Завантажити відео чи фото за посиланням"),
    ("about", "Про бота та автора"),
];

impl Command {
    /// Recognizes a command at the start of `text`, bare (`/tag_all`) or addressed
    /// to this bot (`/tag_all@this_bot`). A command addressed to another bot is not ours.
    pub fn parse(text: &str, bot_username: &str) -> Option<Self> {
        let command = text.split_whitespace().next()?.strip_prefix('/')?;

        let (name, addressee) = match command.split_once('@') {
            Some((name, addressee)) => (name, Some(addressee)),
            None => (command, None),
        };
        if addressee.is_some_and(|addressee| !addressee.eq_ignore_ascii_case(bot_username)) {
            return None;
        }

        match name.to_ascii_lowercase().as_str() {
            "start" => Some(Self::Start),
            "about" => Some(Self::About),
            "rmkb" => Some(Self::RemoveKeyboard),
            "tag_all" => Some(Self::TagAll { with_message: true }),
            "tag_all_without_msg" => Some(Self::TagAll {
                with_message: false,
            }),
            "set_tag_msg" => Some(Self::SetTagMessage),
            "dl" => Some(Self::Download),
            _ => None,
        }
    }

    pub fn menu() -> Vec<BotCommand> {
        MENU.iter()
            .map(|(command, description)| {
                BotCommand::builder()
                    .command(*command)
                    .description(*description)
                    .build()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Command, MENU};

    const BOT: &str = "multi_bot";

    #[test]
    fn bare_commands() {
        assert_eq!(Command::parse("/start", BOT), Some(Command::Start));
        assert_eq!(Command::parse("/about", BOT), Some(Command::About));
        assert_eq!(Command::parse("/rmkb", BOT), Some(Command::RemoveKeyboard));
        assert_eq!(
            Command::parse("/tag_all", BOT),
            Some(Command::TagAll { with_message: true })
        );
        assert_eq!(
            Command::parse("/tag_all_without_msg", BOT),
            Some(Command::TagAll {
                with_message: false
            })
        );
        assert_eq!(
            Command::parse("/set_tag_msg", BOT),
            Some(Command::SetTagMessage)
        );
        assert_eq!(
            Command::parse("/dl https://vm.tiktok.com/x", BOT),
            Some(Command::Download)
        );
    }

    #[test]
    fn case_and_trailing_words_do_not_matter() {
        assert_eq!(
            Command::parse("/RMKB please", BOT),
            Some(Command::RemoveKeyboard)
        );
        assert_eq!(
            Command::parse("/tag_all everyone wake up", BOT),
            Some(Command::TagAll { with_message: true })
        );
    }

    #[test]
    fn commands_addressed_to_this_bot() {
        assert_eq!(
            Command::parse("/rmkb@multi_bot", BOT),
            Some(Command::RemoveKeyboard)
        );
        assert_eq!(
            Command::parse("/about@Multi_Bot now", BOT),
            Some(Command::About)
        );
    }

    #[test]
    fn commands_addressed_to_another_bot_are_ignored() {
        assert_eq!(Command::parse("/start@MinionRobot", BOT), None);
        assert_eq!(Command::parse("/tag_all@other_bot", BOT), None);
    }

    #[test]
    fn everything_else_is_ignored() {
        assert_eq!(Command::parse("/stop", BOT), None);
        assert_eq!(Command::parse("/tag_all_now", BOT), None);
        assert_eq!(Command::parse("rmkb", BOT), None);
        assert_eq!(Command::parse("please /rmkb", BOT), None);
        assert_eq!(Command::parse("", BOT), None);
    }

    #[test]
    fn every_menu_entry_is_a_real_command() {
        for (name, _) in MENU {
            assert!(Command::parse(&format!("/{name}"), BOT).is_some(), "{name}");
        }
    }
}
