//! What the owner's menu shows: each screen as text and buttons, made from
//! the access list alone. Every button says in its data where it leads, so
//! nothing has to be remembered between taps.

use frankenstein::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::handlers::access::{self, Action};
use crate::store::{Access, Status};
use crate::texts;

/// How many chats a page of a section lists.
pub const PAGE: usize = 10;

/// How many characters of a name a button shows.
const NAME_LENGTH: usize = 40;

/// A part of the access list with a screen of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Groups and people who wait for the owner's decision.
    Pending,
    /// The allowed groups.
    Groups,
    /// The allowed people.
    People,
    /// The denied people.
    Denied,
}

impl Section {
    pub const ALL: [Self; 4] = [Self::Pending, Self::Groups, Self::People, Self::Denied];

    /// The section the chat is listed in.
    pub fn of(access: &Access) -> Self {
        match (access.status, access.is_group()) {
            (Status::Pending, _) => Self::Pending,
            (Status::Allowed, true) => Self::Groups,
            (Status::Allowed, false) => Self::People,
            (Status::Denied, _) => Self::Denied,
        }
    }

    /// What a button's data calls the section.
    pub fn letter(self) -> char {
        match self {
            Self::Pending => 'p',
            Self::Groups => 'g',
            Self::People => 'u',
            Self::Denied => 'd',
        }
    }

    pub fn from_letter(letter: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|section| letter.chars().eq([section.letter()]))
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Pending => texts::MENU_PENDING,
            Self::Groups => texts::MENU_GROUPS,
            Self::People => texts::MENU_PEOPLE,
            Self::Denied => texts::MENU_DENIED,
        }
    }

    fn count(self, list: &[Access]) -> usize {
        list.iter()
            .filter(|access| Self::of(access) == self)
            .count()
    }
}

/// A page of a section: where the page of a chat was opened from, and
/// where its "back" button leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin {
    pub section: Section,
    /// Counted from zero.
    pub page: usize,
}

/// What a button of the menu does, as its data spells it: `adm:home`,
/// `adm:list:<section>:<page>`, `adm:chat:<chat id>:<section>:<page>` and so on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    Home,
    List(Origin),
    /// The page of one chat.
    Chat {
        chat_id: i64,
        origin: Origin,
    },
    Act {
        action: Action,
        chat_id: i64,
        origin: Origin,
    },
    /// "Yes" to removing an allowed group.
    Sure {
        chat_id: i64,
        origin: Origin,
    },
    Status,
    /// A button that is only a label.
    Noop,
}

impl Tap {
    pub fn parse(data: &str) -> Option<Self> {
        let parts: Vec<&str> = data.split(':').collect();
        match parts.as_slice() {
            ["adm", "home"] => Some(Self::Home),
            ["adm", "status"] => Some(Self::Status),
            ["adm", "noop"] => Some(Self::Noop),
            ["adm", "list", section, page] => Some(Self::List(origin(section, page)?)),
            ["adm", verb, chat_id, section, page] => {
                let chat_id = chat_id.parse().ok()?;
                let origin = origin(section, page)?;
                let act = |action| Self::Act {
                    action,
                    chat_id,
                    origin,
                };
                match *verb {
                    "chat" => Some(Self::Chat { chat_id, origin }),
                    "sure" => Some(Self::Sure { chat_id, origin }),
                    "allow" => Some(act(Action::Allow)),
                    "deny" => Some(act(Action::Deny)),
                    "remove" => Some(act(Action::Remove)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The data of a button that does this: what `parse` reads back.
    pub fn data(self) -> String {
        let place = |origin: Origin| format!("{}:{}", origin.section.letter(), origin.page);
        match self {
            Self::Home => "adm:home".to_owned(),
            Self::Status => "adm:status".to_owned(),
            Self::Noop => "adm:noop".to_owned(),
            Self::List(origin) => format!("adm:list:{}", place(origin)),
            Self::Chat { chat_id, origin } => format!("adm:chat:{chat_id}:{}", place(origin)),
            Self::Sure { chat_id, origin } => format!("adm:sure:{chat_id}:{}", place(origin)),
            Self::Act {
                action,
                chat_id,
                origin,
            } => {
                let verb = match action {
                    Action::Allow => "allow",
                    Action::Deny => "deny",
                    Action::Remove => "remove",
                };
                format!("adm:{verb}:{chat_id}:{}", place(origin))
            }
        }
    }
}

fn origin(section: &str, page: &str) -> Option<Origin> {
    Some(Origin {
        section: Section::from_letter(section)?,
        page: page.parse().ok()?,
    })
}

/// One state of the menu: its text, in Telegram's HTML, and its buttons.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub text: String,
    pub keyboard: InlineKeyboardMarkup,
}

impl Screen {
    fn new(text: String, rows: Vec<Vec<InlineKeyboardButton>>) -> Self {
        let keyboard = InlineKeyboardMarkup::builder()
            .inline_keyboard(rows)
            .build();
        Self { text, keyboard }
    }
}

/// The first screen: a button per section, with how many chats it holds.
pub fn home(list: &[Access]) -> Screen {
    let section = |section: Section| {
        let label = format!("{} ({})", section.title(), section.count(list));
        button(label, Tap::List(Origin { section, page: 0 }))
    };
    let rows = vec![
        vec![section(Section::Pending)],
        vec![section(Section::Groups), section(Section::People)],
        vec![section(Section::Denied)],
        vec![button(texts::MENU_STATUS, Tap::Status)],
    ];
    Screen::new(texts::PANEL_TITLE.to_owned(), rows)
}

/// A page of a section: a button per chat, which opens the page of the
/// chat. A page past the end, as after the list shrank, is the last one.
pub fn list(list: &[Access], origin: Origin) -> Screen {
    let section = origin.section;
    let chats: Vec<&Access> = (list.iter())
        .filter(|access| Section::of(access) == section)
        .collect();
    let pages = chats.len().div_ceil(PAGE).max(1);
    let page = origin.page.min(pages - 1);
    let at = |page| Origin { section, page };

    let mut text = format!("<b>{} ({})</b>", section.title(), chats.len());
    if chats.is_empty() {
        text.push_str("\n\n");
        text.push_str(texts::SECTION_EMPTY);
    }

    let mut rows: Vec<_> = (chats.iter().skip(page * PAGE).take(PAGE))
        .map(|access| {
            let chat = Tap::Chat {
                chat_id: access.chat_id,
                origin: at(page),
            };
            vec![button(name_of(access), chat)]
        })
        .collect();
    if pages > 1 {
        let mut turn = Vec::new();
        if page > 0 {
            turn.push(button("◀", Tap::List(at(page - 1))));
        }
        turn.push(button(format!("{}/{pages}", page + 1), Tap::Noop));
        if page + 1 < pages {
            turn.push(button("▶", Tap::List(at(page + 1))));
        }
        rows.push(turn);
    }
    rows.push(vec![button(texts::BACK_TO_MENU, Tap::Home)]);
    Screen::new(text, rows)
}

fn button(text: impl Into<String>, tap: Tap) -> InlineKeyboardButton {
    InlineKeyboardButton::builder()
        .text(text)
        .callback_data(tap.data())
        .build()
}

/// What a button calls the chat: its name, cut if it is long.
fn name_of(access: &Access) -> String {
    let label = access::label(access);
    if label.chars().count() <= NAME_LENGTH {
        return label;
    }
    let mut cut: String = label.chars().take(NAME_LENGTH - 1).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::{Origin, Screen, Section, Tap, home, list};
    use crate::handlers::access::Action;
    use crate::store::{Access, Status};
    use crate::texts;

    fn access(chat_id: i64, title: &str, status: Status) -> Access {
        Access {
            chat_id,
            title: title.to_owned(),
            status,
        }
    }

    /// `count` allowed groups, "Group 01" with the id -1 and so on.
    fn groups(count: i64) -> Vec<Access> {
        (1..=count)
            .map(|number| access(-number, &format!("Group {number:02}"), Status::Allowed))
            .collect()
    }

    /// The buttons of the screen, each as its label and its data.
    fn rows(screen: &Screen) -> Vec<Vec<(String, String)>> {
        let row = |row: &Vec<frankenstein::types::InlineKeyboardButton>| {
            row.iter()
                .map(|button| {
                    let data = button.callback_data.clone().unwrap_or_default();
                    (button.text.clone(), data)
                })
                .collect()
        };
        screen.keyboard.inline_keyboard.iter().map(row).collect()
    }

    fn button(text: &str, data: &str) -> (String, String) {
        (text.to_owned(), data.to_owned())
    }

    const fn at(section: Section, page: usize) -> Origin {
        Origin { section, page }
    }

    #[test]
    fn a_tap_survives_the_trip_through_a_button() {
        let origin = at(Section::Groups, 2);
        let far = at(Section::Denied, 123_456);
        for tap in [
            Tap::Home,
            Tap::Status,
            Tap::Noop,
            Tap::List(origin),
            Tap::List(at(Section::Pending, 0)),
            Tap::List(at(Section::People, 1)),
            Tap::Chat {
                chat_id: -1_001_234_567_890,
                origin: far,
            },
            Tap::Act {
                action: Action::Allow,
                chat_id: 5,
                origin,
            },
            Tap::Act {
                action: Action::Deny,
                chat_id: 5,
                origin,
            },
            Tap::Act {
                action: Action::Remove,
                chat_id: -1_001_234_567_890,
                origin: far,
            },
            Tap::Sure {
                chat_id: -100,
                origin,
            },
        ] {
            let data = tap.data();
            assert!(data.len() <= 64, "{data}");
            assert_eq!(Tap::parse(&data), Some(tap), "{data}");
        }
        assert_eq!(Tap::Home.data(), "adm:home");
        assert_eq!(Tap::List(origin).data(), "adm:list:g:2");
        let chat = Tap::Chat {
            chat_id: -100,
            origin,
        };
        assert_eq!(chat.data(), "adm:chat:-100:g:2");
    }

    #[test]
    fn mangled_data_is_not_a_tap() {
        for data in [
            "",
            "remove",
            "adm",
            "adm:",
            "adm:home:1",
            "adm:list",
            "adm:list:x:0",
            "adm:list:g:-1",
            "adm:list:g:0:9",
            "adm:list:gg:0",
            "adm:chat:abc:g:0",
            "adm:chat:5:g",
            "adm:burn:5:g:0",
            "ask:allow:5",
            "panel:remove:5",
        ] {
            assert_eq!(Tap::parse(data), None, "{data}");
        }
    }

    #[test]
    fn home_counts_every_section() {
        let chats = [
            access(-1, "Waiting group", Status::Pending),
            access(5, "Waiting person", Status::Pending),
            access(-2, "Group", Status::Allowed),
            access(6, "Ann", Status::Allowed),
            access(7, "Bob", Status::Allowed),
            access(8, "Cat", Status::Allowed),
        ];

        let screen = home(&chats);

        assert_eq!(screen.text, texts::PANEL_TITLE);
        assert_eq!(
            rows(&screen),
            [
                vec![button("⏳ Запити (2)", "adm:list:p:0")],
                vec![
                    button("👥 Групи (1)", "adm:list:g:0"),
                    button("👤 Люди (3)", "adm:list:u:0")
                ],
                vec![button("🚫 Відхилені (0)", "adm:list:d:0")],
                vec![button("ℹ️ Стан бота", "adm:status")],
            ]
        );
    }

    #[test]
    fn a_section_shows_ten_chats_a_page() {
        let screen = list(&groups(23), at(Section::Groups, 1));

        assert_eq!(screen.text, "<b>👥 Групи (23)</b>");
        let rows = rows(&screen);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0], [button("Group 11", "adm:chat:-11:g:1")]);
        assert_eq!(rows[9], [button("Group 20", "adm:chat:-20:g:1")]);
        assert_eq!(
            rows[10],
            [
                button("◀", "adm:list:g:0"),
                button("2/3", "adm:noop"),
                button("▶", "adm:list:g:2")
            ]
        );
        assert_eq!(rows[11], [button("⬅ Меню", "adm:home")]);
    }

    #[test]
    fn the_first_and_last_pages_have_one_arrow() {
        let first = rows(&list(&groups(23), at(Section::Groups, 0)));
        assert_eq!(
            first[10],
            [button("1/3", "adm:noop"), button("▶", "adm:list:g:1")]
        );

        let last = rows(&list(&groups(23), at(Section::Groups, 2)));
        assert_eq!(last.len(), 5);
        assert_eq!(last[2], [button("Group 23", "adm:chat:-23:g:2")]);
        assert_eq!(
            last[3],
            [button("◀", "adm:list:g:1"), button("3/3", "adm:noop")]
        );
    }

    #[test]
    fn a_short_section_has_no_arrows() {
        let rows = rows(&list(&groups(3), at(Section::Groups, 0)));

        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3], [button("⬅ Меню", "adm:home")]);
    }

    #[test]
    fn exactly_ten_chats_fit_one_page() {
        let rows = rows(&list(&groups(10), at(Section::Groups, 0)));

        assert_eq!(rows.len(), 11);
        assert_eq!(rows[10], [button("⬅ Меню", "adm:home")]);
    }

    #[test]
    fn a_page_past_the_end_is_the_last_page() {
        let screen = list(&groups(23), at(Section::Groups, 7));

        let rows = rows(&screen);
        assert_eq!(rows[0], [button("Group 21", "adm:chat:-21:g:2")]);
        assert_eq!(
            rows[3],
            [button("◀", "adm:list:g:1"), button("3/3", "adm:noop")]
        );
    }

    #[test]
    fn an_empty_section_says_so() {
        let screen = list(&groups(3), at(Section::Denied, 4));

        assert_eq!(screen.text, "<b>🚫 Відхилені (0)</b>\n\nТут поки порожньо.");
        assert_eq!(rows(&screen), [vec![button("⬅ Меню", "adm:home")]]);
    }

    #[test]
    fn a_section_holds_only_its_own() {
        let chats = [
            access(-1, "Waiting group", Status::Pending),
            access(5, "Waiting person", Status::Pending),
            access(-2, "Group", Status::Allowed),
            access(6, "Ann", Status::Allowed),
            access(7, "Bob", Status::Denied),
        ];
        let labels = |section| -> Vec<String> {
            let mut rows = rows(&list(&chats, at(section, 0)));
            rows.pop();
            rows.into_iter().map(|row| row[0].0.clone()).collect()
        };

        assert_eq!(
            labels(Section::Pending),
            ["Waiting group", "Waiting person"]
        );
        assert_eq!(labels(Section::Groups), ["Group"]);
        assert_eq!(labels(Section::People), ["Ann"]);
        assert_eq!(labels(Section::Denied), ["Bob"]);
    }

    #[test]
    fn a_chat_is_listed_by_its_id_until_its_name_is_known_and_long_names_are_cut() {
        let chats = [
            access(-100, "", Status::Allowed),
            access(-200, &"я".repeat(60), Status::Allowed),
        ];

        let rows = rows(&list(&chats, at(Section::Groups, 0)));

        assert_eq!(rows[0][0].0, "-100");
        assert_eq!(rows[1][0].0, format!("{}…", "я".repeat(39)));
    }
}
