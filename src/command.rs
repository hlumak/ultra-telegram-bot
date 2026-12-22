//! Turns message text into one of the bot's commands.

use frankenstein::types::BotCommand;

use crate::texts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Start,
    About,
    RemoveKeyboard,
    TagAll {
        with_message: bool,
    },
    SetTagMessage,
    Download,
    /// `/music <name>`: find a song and send it as audio.
    Music,
    /// `/leave_join_random`: step out of the games of chance, or back in.
    ToggleGames,
    /// `/q`: make a quote sticker.
    Quote,
    /// `/qs`: save a quote sticker to the pack of the group.
    SaveQuote,
    /// `/qd`: remove a sticker from the pack of the group.
    DropQuote,
    /// `/uno`: gather a game of UNO.
    Uno,
    /// `/admin`: the owner's panel. Not in the menu: it is for one person.
    Admin,
}

/// The commands shown in Telegram's `/` menu, with their descriptions.
const MENU: [(&str, &str); 12] = [
    ("tag_all", "Тегнути всіх учасників групи"),
    ("tag_all_without_msg", "Тегнути всіх без повідомлення"),
    ("set_tag_msg", "Змінити повідомлення для тегування"),
    ("rmkb", "Прибрати клавіатуру іншого бота"),
    ("dl", "Завантажити відео чи фото за посиланням"),
    ("music", "Знайти пісню за назвою й надіслати її"),
    ("q", "Зробити стікер-цитату з повідомлення"),
    ("qs", "Додати стікер-цитату до паку групи"),
    ("qd", "Прибрати стікер з паку групи"),
    ("leave_join_random", "Вийти з рандому або повернутися"),
    (UNO, "Зіграти в УНО"),
    ("about", "Про бота та автора"),
];

const UNO: &str = "uno";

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
            "music" => Some(Self::Music),
            "leave_join_random" => Some(Self::ToggleGames),
            "q" => Some(Self::Quote),
            "qs" => Some(Self::SaveQuote),
            "qd" => Some(Self::DropQuote),
            UNO => Some(Self::Uno),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// The menu of the owner's private chat with the bot: the panel, then
    /// what everyone has.
    pub fn owner_menu(with_uno: bool) -> Vec<BotCommand> {
        let admin = BotCommand::builder()
            .command("admin")
            .description(texts::ADMIN_COMMAND)
            .build();
        std::iter::once(admin).chain(Self::menu(with_uno)).collect()
    }

    /// What everyone has. `/uno` is there only when the game is set up.
    pub fn menu(with_uno: bool) -> Vec<BotCommand> {
        MENU.iter()
            .filter(|(command, _)| with_uno || *command != UNO)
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
    use frankenstein::types::BotCommand;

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
        assert_eq!(
            Command::parse("/music lady gaga the dead dance", BOT),
            Some(Command::Music)
        );
        assert_eq!(
            Command::parse("/leave_join_random", BOT),
            Some(Command::ToggleGames)
        );
        assert_eq!(Command::parse("/q 3", BOT), Some(Command::Quote));
        assert_eq!(Command::parse("/q 3 2", BOT), Some(Command::Quote));
        assert_eq!(Command::parse("/qs 💜", BOT), Some(Command::SaveQuote));
        assert_eq!(Command::parse("/qd", BOT), Some(Command::DropQuote));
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
    fn the_panel_has_a_command_but_stays_out_of_the_menu() {
        assert_eq!(Command::parse("/admin", BOT), Some(Command::Admin));
        assert!(
            Command::menu(true)
                .iter()
                .all(|command| command.command != "admin")
        );
    }

    #[test]
    fn the_owner_has_the_panel_in_their_menu() {
        let owner_menu = Command::owner_menu(true);

        assert_eq!(owner_menu[0].command, "admin");
        assert_eq!(owner_menu[1..], Command::menu(true));
        for entry in &owner_menu {
            let command = format!("/{}", entry.command);
            assert!(Command::parse(&command, BOT).is_some(), "{command}");
        }
    }

    #[test]
    fn uno_is_in_the_menu_only_when_it_is_set_up() {
        assert_eq!(Command::parse("/uno@multi_bot", BOT), Some(Command::Uno));
        let has_uno = |menu: Vec<BotCommand>| menu.iter().any(|entry| entry.command == "uno");
        assert!(has_uno(Command::menu(true)) && has_uno(Command::owner_menu(true)));
        assert!(!has_uno(Command::menu(false)) && !has_uno(Command::owner_menu(false)));
        assert_eq!(Command::menu(true).last().unwrap().command, "about");
    }

    #[test]
    fn every_menu_entry_is_a_real_command() {
        for (name, _) in MENU {
            assert!(Command::parse(&format!("/{name}"), BOT).is_some(), "{name}");
        }
    }
}
