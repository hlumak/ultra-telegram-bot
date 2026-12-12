# Admin Menu Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `/admin` becomes a menu that redraws in place: home with counts, paged sections, a page per chat with its actions, a confirmation before leaving a group, and a bot status screen.

**Architecture:** Every button carries the whole state in its callback data (`adm:…`), so nothing is remembered between taps. Rendering is pure: `admin_screens.rs` turns data into a `Screen` (HTML text + keyboard); `admin.rs` reads the tap, performs the action through the existing `access::decide`, loads the data and sends or edits the one panel message.

**Tech Stack:** Rust 2024, frankenstein 0.54, libsql. Tests use the scripted server in `src/testing.rs`.

**Spec:** `docs/superpowers/specs/2026-12-12-admin-menu-design.md` (and `2026-12-12-admin-panel-design.md`, which stays in force).

## Global Constraints

- Only the owner (`access::is_owner`) sees or operates any screen; a tap by anyone else is acknowledged with no text and changes nothing.
- One panel message, edited in place; a failed edit ("message is not modified") is logged at `info!` and the tap is still acknowledged.
- Requests keep arriving as separate messages with `ask:allow:<id>` / `ask:deny:<id>` buttons; their behaviour and tests do not change.
- Callback data stays within 64 bytes.
- All text is Ukrainian, in `src/texts.rs`; every name goes through `mentions::escape_html` in HTML; button labels are plain text.
- Lists are paged in memory from `Store::access_list()`; 10 chats per page.
- `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings` (pedantic) and `cargo test --locked` pass after every task. Clippy rejects unused code, so each task wires in what it adds.
- Commits end with `Co-Authored-By: Claude Mythos 5.2 <noreply@anthropic.com>`. Do not push: a push to `main` deploys.

## Review Focus

1. **A tap on a page that no longer exists** (the list shrank): the last existing page is shown, never an empty page or a panic. (Task 2 test.)
2. **A tap about a chat that left the list meanwhile**: answered with `texts::STALE_REQUEST`, the section's list is shown. (Task 3 test.)
3. **Forged or mangled callback data, or a tap by a non-owner**: parsed to nothing or refused; nothing changes. (Task 2 tests.)
4. **A button of the old flat panel** (`panel:…` data): opens the home screen instead of doing nothing. (Task 2 test.)
5. **Removing an allowed group needs two taps**; the first changes nothing. (Task 3 test.)

## File Structure

- `src/store.rs` — `Access` gains `since`.
- `src/handlers/admin_screens.rs` (new) — `Section`, `Tap`, `Screen` and the pure functions that render each screen; unit-tested without a server.
- `src/handlers/admin.rs` — rewritten: `open`, `tap`; the flat `render` and its tests go away.
- `src/handlers/access.rs` — `Press` loses `from_panel`; `decide` takes the action and the chat.
- `src/app.rs` — callback routing. `src/command.rs`, `src/main.rs` — the owner's own `/` menu.
- `src/texts.rs`, `README.md`.

## Callback data (decided here, used by every task)

| Data | Meaning |
|---|---|
| `adm:home` | home screen |
| `adm:list:<s>:<page>` | page `<page>` (from 0) of section `<s>` |
| `adm:chat:<id>:<s>:<page>` | the page of chat `<id>`, opened from that list page |
| `adm:allow:<id>:<s>:<page>` / `adm:deny:…` / `adm:remove:…` | the action, then where to go back |
| `adm:sure:<id>:<s>:<page>` | "Yes" of the confirmation: remove an allowed group |
| `adm:status` | bot status |
| `adm:noop` | the `2/3` page indicator: acknowledged, nothing else |

`<s>` is one letter: `p` waiting, `g` allowed groups, `u` allowed people, `d` denied.

---

### Task 1: Home and sections

**Files:**
- Create: `src/handlers/admin_screens.rs`
- Modify: `src/handlers/admin.rs` (rewrite), `src/handlers/mod.rs`, `src/handlers/access.rs`, `src/app.rs`, `src/texts.rs`

**Interfaces:**
- Produces, in `admin_screens.rs`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section { Pending, Groups, People, Denied }
impl Section {
    pub const ALL: [Self; 4];
    pub fn of(access: &Access) -> Self;
    pub fn letter(self) -> char;                 // p g u d
    pub fn from_letter(letter: &str) -> Option<Self>;
}

/// Where a chat's page was opened from, to go back there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Origin { pub section: Section, pub page: usize }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    Home,
    List(Origin),
    Chat { chat_id: i64, origin: Origin },
    Act { action: Action, chat_id: i64, origin: Origin },   // access::Action
    Sure { chat_id: i64, origin: Origin },
    Status,
    Noop,
}
impl Tap {
    pub fn parse(data: &str) -> Option<Self>;
    pub fn data(self) -> String;                 // the inverse of parse
}

pub struct Screen { pub text: String, pub keyboard: InlineKeyboardMarkup }

pub const PAGE: usize = 10;
pub fn home(list: &[Access]) -> Screen;
/// `origin.page` past the end shows the last page.
pub fn list(list: &[Access], origin: Origin) -> Screen;
```

- Produces, in `admin.rs`: `pub async fn open(app: &App, message: &Message) -> Result<()>` (sends `home`); `pub async fn tap(app: &App, query: &CallbackQuery, tap: Tap) -> Result<()>` (in this task handles `Home`, `List`, `Noop`; every other tap is acknowledged with no text — Tasks 2 and 3 fill them in).
- Changes, in `access.rs`: `Press { action, chat_id }` parses only `ask:<allow|deny>:<id>`; `decide(app: &App, query: &CallbackQuery, action: Action, chat_id: i64) -> Result<Option<Access>>`; `decision_buttons(access: &Access)` (always `ask:`).
- Routing in `App::route_press`, in this order: data starting with `panel:` → `admin::tap(…, Tap::Home)`; `Tap::parse` → `admin::tap`; `Press::parse` → `access::answer_request`; else the existing remove-button path.
- Texts:

```rust
pub const MENU_PENDING: &str = "⏳ Запити";
pub const MENU_GROUPS: &str = "👥 Групи";
pub const MENU_PEOPLE: &str = "👤 Люди";
pub const MENU_DENIED: &str = "🚫 Відхилені";
pub const MENU_STATUS: &str = "ℹ️ Стан бота";
pub const BACK_TO_MENU: &str = "⬅ Меню";
pub const SECTION_EMPTY: &str = "Тут поки порожньо.";
```

  `PANEL_TITLE` stays; `PANEL_EMPTY`, `PANEL_PENDING`, `PANEL_GROUPS`, `PANEL_PEOPLE`, `PANEL_DENIED`, `PANEL_MORE` are removed with the flat panel.

**Screens:**
- Home: text `PANEL_TITLE`. Rows: `[⏳ Запити (n)]`; `[👥 Групи (n)] [👤 Люди (n)]`; `[🚫 Відхилені (n)]`; `[ℹ️ Стан бота]`. Data: `adm:list:<s>:0`, `adm:status`.
- List: text `<b>{section title} ({count})</b>`, plus `\n\n{SECTION_EMPTY}` when the section is empty. One row per chat on the page: label = the name cut to 40 characters (existing `name_of` rule; the id while the name is empty), data `adm:chat:<id>:<s>:<page>`. With more than one page, a row `[◀] [2/3] [▶]` — `◀` and `▶` only where there is a page to go to, the indicator is `adm:noop`. Last row `[⬅ Меню]` → `adm:home`.

- [ ] **Step 1: Write the failing tests** in `admin_screens.rs`:

```rust
#[test]
fn a_tap_survives_the_trip_through_a_button() {
    let origin = Origin { section: Section::Groups, page: 2 };
    for tap in [Tap::Home, Tap::Status, Tap::Noop, Tap::List(origin),
        Tap::Chat { chat_id: -1_001_234_567_890, origin },
        Tap::Act { action: Action::Allow, chat_id: 5, origin },
        Tap::Act { action: Action::Deny, chat_id: 5, origin },
        Tap::Act { action: Action::Remove, chat_id: -100, origin },
        Tap::Sure { chat_id: -100, origin }] {
        let data = tap.data();
        assert!(data.len() <= 64, "{data}");
        assert_eq!(Tap::parse(&data), Some(tap), "{data}");
    }
    assert_eq!(Tap::List(origin).data(), "adm:list:g:2");
    assert_eq!(Tap::Chat { chat_id: -100, origin }.data(), "adm:chat:-100:g:2");
}

#[test]
fn mangled_data_is_not_a_tap() {
    for data in ["", "remove", "adm", "adm:", "adm:list", "adm:list:x:0", "adm:list:g:-1",
        "adm:list:g:0:9", "adm:chat:abc:g:0", "adm:burn:5:g:0", "ask:allow:5", "panel:remove:5"] {
        assert_eq!(Tap::parse(data), None, "{data}");
    }
}

#[test]
fn home_counts_every_section() {
    // list: 2 pending (one group, one person), 1 allowed group, 3 allowed people, 0 denied
    // rows[0][0].text == "⏳ Запити (2)", data "adm:list:p:0"
    // rows[1][0].text == "👥 Групи (1)", rows[1][1].text == "👤 Люди (3)"
    // rows[2][0].text == "🚫 Відхилені (0)", rows[3][0] == ("ℹ️ Стан бота", "adm:status")
    // text == texts::PANEL_TITLE
}

#[test]
fn a_section_shows_ten_chats_a_page() {
    // 23 allowed groups "Group 01".."Group 23"; list(.., Groups page 1)
    // text == "<b>👥 Групи (23)</b>"; 10 chat rows, first "Group 11" → "adm:chat:<id>:g:1"
    // nav row: [◀ → adm:list:g:0] [2/3 → adm:noop] [▶ → adm:list:g:2]; last row [⬅ Меню → adm:home]
}

#[test]
fn the_first_and_last_pages_have_one_arrow() {
    // page 0: nav row is [1/3] [▶]; page 2: [◀] [3/3], 3 chat rows
}

#[test]
fn a_short_section_has_no_arrows() { /* 3 groups: rows == 3 chats + [⬅ Меню] */ }

#[test]
fn a_page_past_the_end_is_the_last_page() {
    // 23 groups, page 7 → same screen as page 2
}

#[test]
fn an_empty_section_says_so() {
    // text == "<b>🚫 Відхилені (0)</b>\n\nТут поки порожньо."; rows == [[⬅ Меню]]
}

#[test]
fn a_section_holds_only_its_own() {
    // mixed list; People page 0 lists only allowed people; Pending lists waiting groups and people
}
```

  and in `admin.rs` (server tests, `app_with_admin`; rewrite the old flat-panel tests):

```rust
async fn the_owner_opens_the_menu()            // /admin → sendMessage to ADMIN, text PANEL_TITLE, 4 rows, HTML
async fn nobody_else_gets_the_menu()           // kept from the old tests: stranger privately, owner in a group → NOTHING
async fn a_tap_on_a_section_redraws_the_message() // press(ADMIN,"adm:list:g:0") → editMessageText (chat ADMIN, message 9) with the list, then answerCallbackQuery without text
async fn a_tap_on_home_goes_back()             // "adm:home" → editMessageText text PANEL_TITLE
async fn the_page_indicator_only_answers()     // "adm:noop" → exactly one request: answerCallbackQuery
async fn nobody_else_taps_the_menu()           // press(5,"adm:list:g:0") → one request: answerCallbackQuery, no text
async fn a_button_of_the_old_panel_opens_the_menu() // press(ADMIN,"panel:remove:-100") with -100 allowed → edit to home; -100 still allowed
async fn a_menu_that_cannot_be_redrawn_still_answers_the_tap() // edit answers 400 → answerCallbackQuery still sent
```

  Update the request tests in `access.rs` only where `Press`'s shape changed (`a_press_is_read_from_its_data`: `panel:remove:5` is now `None`).
- [ ] **Step 2: Run** `cargo test --locked admin` — expected: compile failure on the new names.
- [ ] **Step 3: Implement** as specified. `tap` is: not the owner → acknowledge; build the `Screen` for the tap; edit the message (`access::message_of`); acknowledge.
- [ ] **Step 4: Run** the three CI commands — expected: all pass.
- [ ] **Step 5: Commit** — `Turn the owner's panel into a menu with pages`.

---

### Task 2: A page per chat, with its actions

**Files:**
- Modify: `src/store.rs`, `src/handlers/admin_screens.rs`, `src/handlers/admin.rs`, `src/texts.rs`

**Interfaces:**
- Consumes: Task 1's `Tap`, `Origin`, `Screen`, `list`; `access::decide`.
- Produces: `Access::since: i64` (unix seconds; `updated_at`, read by `access` and `access_list`);

```rust
/// What the bot holds for a group.
pub struct Holdings { pub has_tag_message: bool, pub pack: Option<String> /* pack name */ }
pub fn chat(access: &Access, holdings: Option<&Holdings>, origin: Origin) -> Screen; // None for a person
pub fn confirm(access: &Access, origin: Origin) -> Screen;
pub fn date(unix: i64) -> String;   // "12.12.2026", UTC
```

- Texts:

```rust
/// HTML; `{id}` is the chat id.
pub const CHAT_ID: &str = "ID: <code>{id}</code>";
/// `{date}` is the day it came to stand so.
pub const STANDS_PENDING: &str = "⏳ Чекає на рішення з {date}";
pub const STANDS_ALLOWED: &str = "✅ Дозволено з {date}";
pub const STANDS_DENIED: &str = "🚫 Відхилено з {date}";
pub const HAS_TAG_MESSAGE: &str = "Повідомлення для тегування: є";
pub const NO_TAG_MESSAGE: &str = "Повідомлення для тегування: немає";
/// HTML; `{link}` is the address of the pack.
pub const HAS_PACK: &str = "Стікерпак: <a href=\"{link}\">відкрити</a>";
pub const NO_PACK: &str = "Стікерпак: немає";
pub const REMOVE_BUTTON_PERSON: &str = "🗑 Прибрати зі списку";
pub const REMOVE_AND_LEAVE_BUTTON: &str = "🗑 Прибрати й вийти";
pub const BACK: &str = "⬅ Назад";
/// HTML; `{title}` is the group.
pub const CONFIRM_REMOVAL: &str = "Прибрати групу «{title}»? Бот вийде з неї.";
pub const CONFIRM_YES: &str = "Так, прибрати";
pub const CONFIRM_NO: &str = "Скасувати";
```

  (`ALLOW_BUTTON`, `DENY_BUTTON`, `DENY_AND_LEAVE_BUTTON`, `REMOVED`, `STALE_REQUEST` exist.) The pack link is `https://t.me/addstickers/<name>`; reuse the helper `handlers/quote.rs` builds it with if there is one.

**Chat screen** (HTML): line 1 `👥 <b>{name}</b>` for a group, `👤 <b>{name}</b>` for a person (full name, escaped; the id while unknown; a person's name is a link `<a href="tg://user?id={id}">`); line 2 `CHAT_ID`; line 3 the standing with `date(access.since)`; for a group two more lines, tag message and pack. Rows by standing — waiting: `[✅ Дозволити] [🚫 Відхилити]` (group: `DENY_AND_LEAVE_BUTTON`); allowed: `[🗑 …]` (group: `REMOVE_AND_LEAVE_BUTTON`, person: `REMOVE_BUTTON_PERSON`); denied: `[✅ Дозволити] [🗑 Прибрати зі списку]`; then `[⬅ Назад]` → `adm:list:<s>:<page>`. Action data: `adm:<action>:<id>:<s>:<page>`.

**Confirm screen:** `CONFIRM_REMOVAL`; `[Так, прибрати]` → `adm:sure:…`, `[Скасувати]` → `adm:chat:…`.

**`tap` rules:**
- `Chat`: row exists → its screen; none → the list of `origin` and `STALE_REQUEST`.
- `Act` with `Remove` on a chat that is an **allowed group** → the confirm screen, nothing changes. Every other `Act` → `decide`.
- `Sure` → `decide(Remove)`.
- After `decide`: `None` → list of `origin` + `STALE_REQUEST`; `Allow` → the chat's screen again (its origin becomes the section it now belongs to, page 0), no text; `Deny`/`Remove` → list of `origin`, text `REMOVED`.

- [ ] **Step 1: Write the failing tests.** Store: `since` of a fresh row is within a few seconds of now and changes on `set_access`. Screens:

```rust
#[test]
fn dates_are_written_day_first() {
    assert_eq!(date(0), "01.01.1970");
    assert_eq!(date(1_797_033_600), "12.12.2026");
    assert_eq!(date(1_709_251_199), "29.02.2024");   // the last second of a leap day
}
#[test] fn a_waiting_group_can_be_allowed_or_denied()   // exact text incl. tag/pack lines; buttons and data
#[test] fn an_allowed_group_can_only_be_removed()       // one action row, REMOVE_AND_LEAVE_BUTTON → adm:remove:-100:g:0
#[test] fn a_denied_person_can_be_allowed_or_removed()
#[test] fn a_group_with_a_pack_links_to_it()            // text contains <a href="https://t.me/addstickers/pack">
#[test] fn a_person_has_no_group_lines_and_is_linked()  // tg://user?id=5, no "Стікерпак"
#[test] fn names_are_escaped_in_the_page_of_a_chat()
#[test] fn back_returns_to_the_page_it_came_from()      // origin Groups page 2 → adm:list:g:2
#[test] fn the_confirmation_offers_yes_and_cancel()     // adm:sure:-100:g:0 and adm:chat:-100:g:0
```

  Server tests in `admin.rs`:

```rust
async fn a_tap_on_a_chat_shows_its_page()
async fn allowing_from_the_page_shows_the_chat_allowed()        // waiting person: ACCESS_GRANTED to them, edit shows "✅ Дозволено з", status Allowed
async fn denying_a_waiting_group_leaves_it_and_returns_to_the_list() // leaveChat, edit = list p, answer REMOVED, row gone
async fn removing_an_allowed_group_asks_first()                 // adm:remove:-100:g:0 → NO leaveChat; edit = confirm; row still Allowed
async fn confirming_removes_the_group_and_leaves_it()           // adm:sure → leaveChat, list, REMOVED, row gone
async fn cancelling_goes_back_to_the_chat()
async fn removing_a_person_needs_no_confirmation()
async fn a_chat_that_left_the_list_is_reported_stale()          // adm:chat / adm:allow / adm:sure on no row → list + STALE_REQUEST
async fn nobody_else_acts_through_the_menu()                    // press(5,"adm:sure:-100:g:0") → row still Allowed, no leaveChat
```

- [ ] **Step 2: Run** `cargo test --locked` — expected: compile failure.
- [ ] **Step 3: Implement.** `date` uses the civil-from-days algorithm (no new dependency).
- [ ] **Step 4: Run** the three CI commands — expected: all pass.
- [ ] **Step 5: Commit** — `Give every chat a page with its actions and ask before leaving a group`.

---

### Task 3: Bot status and the owner's own command menu

**Files:**
- Modify: `src/handlers/admin_screens.rs`, `src/handlers/admin.rs`, `src/command.rs`, `src/main.rs`, `src/texts.rs`, `README.md`

**Interfaces:**
- Produces: `pub struct Health { pub version: &'static str, pub downloads: bool, pub members: bool }`; `pub fn status(health: &Health, list: &[Access]) -> Screen`; `Command::owner_menu() -> Vec<BotCommand>` (the public `MENU` plus `("admin", "Адмін-панель")` as the first entry).
- Texts:

```rust
/// HTML.
pub const STATUS_TITLE: &str = "ℹ️ <b>Стан бота</b>";
/// `{version}` is the version of the bot.
pub const STATUS_VERSION: &str = "Версія: {version}";
pub const DOWNLOADS_ON: &str = "Завантаження: працюють ✅";
pub const DOWNLOADS_OFF: &str = "Завантаження: вимкнені ❌";
pub const MEMBERS_ON: &str = "Тегування й рандом: працюють ✅";
pub const MEMBERS_OFF: &str = "Тегування й рандом: не налаштовані ❌";
```

**Status screen:** `STATUS_TITLE`, blank line, version (`env!("CARGO_PKG_VERSION")`), downloads (`app.downloader.is_some()`), members (`app.members.is_some()`), blank line, one line per section `"{section title}: {count}"` in the order of `Section::ALL`. One row: `[⬅ Меню]`.

**Owner's menu:** in `main.rs::start`, after the public menu, when `ADMIN_ID` is set: `setMyCommands` with `Command::owner_menu()` and scope `BotCommandScope::Chat` of the owner's id; a failure (the owner never started the bot) is a `warn!`, not an error.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn the_status_tells_what_works_and_how_many_are_listed()
// health {version:"1.2.3", downloads:true, members:false}; 1 pending, 2 groups, 0 people, 1 denied
// text == "ℹ️ <b>Стан бота</b>\n\nВерсія: 1.2.3\nЗавантаження: працюють ✅\n\
//   Тегування й рандом: не налаштовані ❌\n\n⏳ Запити: 1\n👥 Групи: 2\n👤 Люди: 0\n🚫 Відхилені: 1"
// rows == [[⬅ Меню → adm:home]]

async fn a_tap_on_the_status_shows_it()   // press(ADMIN,"adm:status") → edit; text contains "Версія: " + CARGO_PKG_VERSION and DOWNLOADS_OFF (the test app has no downloader)

#[test] fn the_owner_has_the_panel_in_their_menu()
// Command::owner_menu()[0].command == "admin"; the rest equals Command::menu(); Command::menu() still has no "admin"
```

- [ ] **Step 2: Run** `cargo test --locked` — expected: compile failure.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: README.** Rewrite the `/admin` bullet of "Who may use the bot": a menu with requests, groups, people, denied and bot status; a page per chat; removing a group asks first; `/admin` shows in the owner's `/` menu.
- [ ] **Step 5: Run** the three CI commands — expected: all pass.
- [ ] **Step 6: Commit** — `Show the bot's status in the menu and list /admin for the owner`.
