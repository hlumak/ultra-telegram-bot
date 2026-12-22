//! What the owner's menu shows: each screen as text and buttons, made from
//! the access list alone. Every button says in its data where it leads, so
//! nothing has to be remembered between taps.

use std::fmt::Write;

use frankenstein::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::handlers::access::{self, Action};
use crate::mentions::escape_html;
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

/// What the bot keeps for a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holdings {
    pub has_tag_message: bool,
    /// The name of the group's sticker pack, as in its address.
    pub pack: Option<String>,
    /// How many of its messages are kept for Трохим.
    pub said: u64,
}

/// The page of one chat: what is known about it and what can be done with
/// it. `holdings` is what the bot keeps for a group; a person has none.
pub fn chat(access: &Access, holdings: Option<&Holdings>, origin: Origin) -> Screen {
    let chat_id = access.chat_id;
    let name = escape_html(&access::label(access)).into_owned();
    let heading = if access.is_group() {
        format!("👥 <b>{name}</b>")
    } else {
        format!("👤 <b><a href=\"tg://user?id={chat_id}\">{name}</a></b>")
    };
    let stands = match access.status {
        Status::Pending => texts::STANDS_PENDING,
        Status::Allowed => texts::STANDS_ALLOWED,
        Status::Denied => texts::STANDS_DENIED,
    };
    let mut lines = vec![
        heading,
        texts::CHAT_ID.replace("{id}", &chat_id.to_string()),
        stands.replace("{date}", &date(access.since)),
    ];
    if let Some(holdings) = holdings {
        let tag_message = if holdings.has_tag_message {
            texts::HAS_TAG_MESSAGE
        } else {
            texts::NO_TAG_MESSAGE
        };
        lines.push(tag_message.to_owned());
        lines.push(match &holdings.pack {
            Some(name) => texts::HAS_PACK.replace("{link}", &pack_link(name)),
            None => texts::NO_PACK.to_owned(),
        });
        if holdings.said > 0 {
            lines.push(texts::HOLDS_SAID.replace("{count}", &holdings.said.to_string()));
        }
    }

    let act = |text: &str, action| {
        let tap = Tap::Act {
            action,
            chat_id,
            origin,
        };
        button(text, tap)
    };
    let group = access.is_group();
    let allow = || act(texts::ALLOW_BUTTON, Action::Allow);
    let actions = match access.status {
        Status::Pending if group => vec![allow(), act(texts::DENY_AND_LEAVE_BUTTON, Action::Deny)],
        Status::Pending => vec![allow(), act(texts::DENY_BUTTON, Action::Deny)],
        Status::Allowed if group => vec![act(texts::REMOVE_AND_LEAVE_BUTTON, Action::Remove)],
        Status::Allowed => vec![act(texts::REMOVE_BUTTON_PERSON, Action::Remove)],
        Status::Denied => vec![allow(), act(texts::REMOVE_BUTTON_PERSON, Action::Remove)],
    };
    let back = vec![button(texts::BACK, Tap::List(origin))];
    Screen::new(lines.join("\n"), vec![actions, back])
}

/// Asks whether to remove an allowed group, which makes the bot leave it.
pub fn confirm(access: &Access, origin: Origin) -> Screen {
    let chat_id = access.chat_id;
    let name = access::label(access);
    let text = texts::CONFIRM_REMOVAL.replace("{title}", &escape_html(&name));
    // "No" comes first: it takes the place of the button that led here, so
    // a second tap by mistake lands on it.
    let rows = vec![
        vec![button(texts::CONFIRM_NO, Tap::Chat { chat_id, origin })],
        vec![button(texts::CONFIRM_YES, Tap::Sure { chat_id, origin })],
    ];
    Screen::new(text, rows)
}

/// What of the bot works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    pub version: &'static str,
    /// Whether the download tools are installed.
    pub downloads: bool,
    /// Whether the bot can list the members of a group, for tagging and the games.
    pub members: bool,
}

/// How the bot is doing, and how many chats each section holds.
pub fn status(health: &Health, list: &[Access]) -> Screen {
    let downloads = if health.downloads {
        texts::DOWNLOADS_ON
    } else {
        texts::DOWNLOADS_OFF
    };
    let members = if health.members {
        texts::MEMBERS_ON
    } else {
        texts::MEMBERS_OFF
    };
    let mut text = format!(
        "{}\n\n{}\n{downloads}\n{members}\n",
        texts::STATUS_TITLE,
        texts::STATUS_VERSION.replace("{version}", health.version),
    );
    for section in Section::ALL {
        // Writing into a `String` cannot fail.
        let _ = write!(text, "\n{}: {}", section.title(), section.count(list));
    }
    Screen::new(text, vec![vec![button(texts::BACK_TO_MENU, Tap::Home)]])
}

/// The address of a sticker pack.
fn pack_link(name: &str) -> String {
    format!("https://t.me/addstickers/{name}")
}

/// The day of `unix`, seconds since 1970, as `12.12.2026`: in UTC, which is
/// near enough for "since when".
pub fn date(unix: i64) -> String {
    // The days are counted from 1 March of the year 0, in 400-year eras:
    // that puts the leap day at the end of a year, where it disturbs nothing.
    let days = unix.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{day:02}.{month:02}.{year}")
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
    use super::{
        Health, Holdings, Origin, Screen, Section, Tap, chat, confirm, date, home, list, status,
    };
    use crate::handlers::access::Action;
    use crate::store::{Access, Status};
    use crate::texts;

    fn access(chat_id: i64, title: &str, status: Status) -> Access {
        Access {
            chat_id,
            title: title.to_owned(),
            status,
            since: DECEMBER_12,
        }
    }

    /// The first second of 12 December 2026, UTC.
    const DECEMBER_12: i64 = 1_797_033_600;

    const NOTHING_HELD: Holdings = Holdings {
        has_tag_message: false,
        pack: None,
        said: 0,
    };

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

    #[test]
    fn dates_are_written_day_first() {
        assert_eq!(date(0), "01.01.1970");
        assert_eq!(date(DECEMBER_12), "12.12.2026");
        assert_eq!(date(DECEMBER_12 - 1), "11.12.2026");
        assert_eq!(
            date(1_709_251_199),
            "29.02.2024",
            "a leap day's last second"
        );
        assert_eq!(date(951_782_400), "29.02.2000");
        assert_eq!(date(4_102_444_800), "01.01.2100");
    }

    #[test]
    fn a_waiting_group_can_be_allowed_or_denied() {
        let group = access(-100, "Group", Status::Pending);

        let screen = chat(&group, Some(&NOTHING_HELD), at(Section::Pending, 0));

        assert_eq!(
            screen.text,
            "👥 <b>Group</b>\n\
             ID: <code>-100</code>\n\
             ⏳ Чекає на рішення з 12.12.2026\n\
             Повідомлення для тегування: немає\n\
             Стікерпак: немає"
        );
        assert_eq!(
            rows(&screen),
            [
                vec![
                    button("✅ Дозволити", "adm:allow:-100:p:0"),
                    button("🚫 Відхилити й вийти", "adm:deny:-100:p:0")
                ],
                vec![button("⬅ Назад", "adm:list:p:0")],
            ]
        );
    }

    #[test]
    fn a_waiting_person_is_denied_without_leaving_anything() {
        let person = access(5, "Ann", Status::Pending);

        let rows = rows(&chat(&person, None, at(Section::Pending, 0)));

        assert_eq!(rows[0][1], button("🚫 Відхилити", "adm:deny:5:p:0"));
    }

    #[test]
    fn an_allowed_group_can_only_be_removed() {
        let group = access(-100, "Group", Status::Allowed);

        let screen = chat(&group, Some(&NOTHING_HELD), at(Section::Groups, 0));

        assert!(screen.text.contains("\n✅ Дозволено з 12.12.2026\n"));
        assert_eq!(
            rows(&screen),
            [
                vec![button("🗑 Прибрати й вийти", "adm:remove:-100:g:0")],
                vec![button("⬅ Назад", "adm:list:g:0")],
            ]
        );
    }

    #[test]
    fn a_denied_person_can_be_allowed_or_removed() {
        let person = access(5, "Ann", Status::Denied);

        let screen = chat(&person, None, at(Section::Denied, 0));

        assert!(screen.text.ends_with("\n🚫 Відхилено з 12.12.2026"));
        assert_eq!(
            rows(&screen),
            [
                vec![
                    button("✅ Дозволити", "adm:allow:5:d:0"),
                    button("🗑 Прибрати зі списку", "adm:remove:5:d:0")
                ],
                vec![button("⬅ Назад", "adm:list:d:0")],
            ]
        );
    }

    #[test]
    fn a_group_shows_what_is_kept_for_it() {
        let group = access(-100, "Group", Status::Allowed);
        let held = Holdings {
            has_tag_message: true,
            pack: Some("quotes_100_by_multi_bot".to_owned()),
            said: 1234,
        };

        let screen = chat(&group, Some(&held), at(Section::Groups, 0));

        assert!(screen.text.ends_with(
            "\nПовідомлення для тегування: є\n\
             Стікерпак: <a href=\"https://t.me/addstickers/quotes_100_by_multi_bot\">відкрити</a>\n\
             Повідомлень у пам'яті Трохима: 1234"
        ));
    }

    #[test]
    fn a_person_has_no_group_lines_and_is_linked() {
        let person = access(5, "Ann <Lee>", Status::Allowed);

        let screen = chat(&person, None, at(Section::People, 0));

        assert_eq!(
            screen.text,
            "👤 <b><a href=\"tg://user?id=5\">Ann &lt;Lee&gt;</a></b>\n\
             ID: <code>5</code>\n\
             ✅ Дозволено з 12.12.2026"
        );
        assert_eq!(
            rows(&screen)[0],
            [button("🗑 Прибрати зі списку", "adm:remove:5:u:0")]
        );
    }

    #[test]
    fn names_are_escaped_and_not_cut_in_the_page_of_a_chat() {
        let name = format!("<b>{}</b>", "я".repeat(60));
        let group = access(-100, &name, Status::Allowed);

        let screen = chat(&group, Some(&NOTHING_HELD), at(Section::Groups, 0));

        let shown = format!("👥 <b>&lt;b&gt;{}&lt;/b&gt;</b>\n", "я".repeat(60));
        assert!(screen.text.starts_with(&shown), "{}", screen.text);
    }

    #[test]
    fn a_group_without_a_known_name_goes_by_its_id() {
        let group = access(-100, "", Status::Allowed);

        let screen = chat(&group, Some(&NOTHING_HELD), at(Section::Groups, 0));

        assert!(
            screen.text.starts_with("👥 <b>-100</b>\n"),
            "{}",
            screen.text
        );
    }

    #[test]
    fn back_returns_to_the_page_it_came_from() {
        let group = access(-100, "Group", Status::Allowed);

        let rows = rows(&chat(&group, Some(&NOTHING_HELD), at(Section::Groups, 2)));

        assert_eq!(
            rows[0],
            [button("🗑 Прибрати й вийти", "adm:remove:-100:g:2")]
        );
        assert_eq!(rows[1], [button("⬅ Назад", "adm:list:g:2")]);
    }

    #[test]
    fn the_confirmation_offers_yes_and_cancel() {
        let group = access(-100, "Group <1>", Status::Allowed);

        let screen = confirm(&group, at(Section::Groups, 2));

        assert_eq!(
            screen.text,
            "Прибрати групу «Group &lt;1&gt;»? Бот вийде з неї."
        );
        assert_eq!(
            rows(&screen),
            [
                vec![button("Скасувати", "adm:chat:-100:g:2")],
                vec![button("Так, прибрати", "adm:sure:-100:g:2")],
            ],
            "a second tap on where \"remove\" was must land on \"cancel\""
        );
    }

    #[test]
    fn the_status_tells_what_works_and_how_many_are_listed() {
        let health = Health {
            version: "1.2.3",
            downloads: true,
            members: false,
        };
        let chats = [
            access(-1, "Waiting", Status::Pending),
            access(-2, "Group", Status::Allowed),
            access(-3, "Other", Status::Allowed),
            access(6, "Bob", Status::Denied),
        ];

        let screen = status(&health, &chats);

        assert_eq!(
            screen.text,
            "ℹ️ <b>Стан бота</b>\n\n\
             Версія: 1.2.3\n\
             Завантаження: працюють ✅\n\
             Тегування й рандом: не налаштовані ❌\n\n\
             ⏳ Запити: 1\n\
             👥 Групи: 2\n\
             👤 Люди: 0\n\
             🚫 Відхилені: 1"
        );
        assert_eq!(rows(&screen), [vec![button("⬅ Меню", "adm:home")]]);
    }

    #[test]
    fn the_status_tells_what_does_not_work() {
        let health = Health {
            version: "1.2.3",
            downloads: false,
            members: true,
        };

        let text = status(&health, &[]).text;

        assert!(text.contains("\nЗавантаження: вимкнені ❌\n"), "{text}");
        assert!(
            text.contains("\nТегування й рандом: працюють ✅\n"),
            "{text}"
        );
    }
}
