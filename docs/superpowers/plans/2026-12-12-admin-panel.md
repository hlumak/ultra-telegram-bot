# Admin Panel Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The bot serves only groups and people its owner approved, and the owner approves, denies and revokes from a private chat with the bot.

**Architecture:** An `access` table in the existing SQLite store holds one row per chat (pending, allowed or denied). A gate at the top of `App::route` consults it; an unknown chat gets a pending row and the owner gets a private message with buttons. Button presses and `/admin` are handled in two new handler modules and share the existing callback route.

**Tech Stack:** Rust 2024, frankenstein 0.54 (Bot API), libsql (SQLite), tokio. Tests use the scripted HTTP server in `src/testing.rs`.

**Spec:** `docs/superpowers/specs/2026-12-12-admin-panel-design.md`

## Global Constraints

- The owner is recognised by numeric id from `ADMIN_ID`, never by username.
- Without `ADMIN_ID` the bot behaves exactly as today (open to everyone); every existing test must pass unchanged in behaviour.
- The bot never sends anything into a group that is not allowed.
- One request per chat: never one per message.
- All user-facing text is Ukrainian and lives in `src/texts.rs`; titles and names are passed through `mentions::escape_html` before going into HTML.
- A chat is a group when its id is negative, a person when positive; no separate "kind" is stored.
- `unsafe` is forbidden; `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings` and `cargo test --locked` must pass after every task.
- Commit messages follow the repository's style (one imperative sentence) and end with
  `Co-Authored-By: Claude Mythos 5.2 <noreply@anthropic.com>`.
- Do not push: a push to `main` deploys to production.

## Review Focus

1. **The owner never started the bot**, so the request cannot be delivered (403): the row stays pending and the request is still reachable, because `/admin` lists pending chats with the same buttons. (Task 5 test.)
2. **Two messages from an unknown group arrive at once**: exactly one request is sent. (Task 2 test on `request_access`, Task 3 test.)
3. **Someone other than the owner presses an access button or forges its callback data**: nothing changes. (Task 4 test.)
4. **A stale button** (the chat was already removed or decided): the press is answered with `texts::STALE_REQUEST` and nothing changes. (Task 4 test.)
5. **The bot is removed from an allowed group, or a group becomes a supergroup** (its id changes): removal forgets the group so re-adding asks again; migration carries the approval to the new id. (Task 3 tests.)

## File Structure

- `src/config.rs` — reads `ADMIN_ID`.
- `src/store.rs` — the `access` table, its one-time seed and its queries.
- `src/handlers/access.rs` (new) — the gate, the request to the owner, and the owner's decisions on button presses.
- `src/handlers/admin.rs` (new) — the `/admin` panel: rendering and redrawing.
- `src/app.rs` — `admin_id` field, the gate call, callback dispatch.
- `src/command.rs` — `Command::Admin` (not in the menu).
- `src/texts.rs`, `src/testing.rs`, `.env.example`, `README.md`.

---

### Task 1: `ADMIN_ID` setting and `App::admin_id`

**Files:**
- Modify: `src/config.rs`, `src/app.rs`, `src/main.rs`, `src/testing.rs`, `.env.example`, `README.md`

**Interfaces:**
- Produces: `Config::admin_id: Option<u64>`; `App::admin_id: Option<u64>` (public field, new last parameter of `App::new`); `App::is_admin(&self, user_id: u64) -> bool` (false when `admin_id` is `None`); `testing::app_with_admin(telegram: &Server, rates: &Server) -> (App, TempDir)` — same as `testing::app` but with `admin_id = Some(testing::ADMIN)` where `pub const ADMIN: u64 = 42`; `testing::private_message_from(user_id: u64, text: &str) -> Message` (private chat whose id equals `user_id`, first name `"Ann"`).

- [ ] **Step 1: Write the failing tests** in `src/config.rs` tests, using the existing `config(&[...])` helper:

```rust
#[test]
fn the_admin_is_optional() {
    assert_eq!(config(&[("BOT_TOKEN", "1:a")]).unwrap().admin_id, None);
}

#[test]
fn the_admin_is_read_as_a_number() {
    let config = config(&[("BOT_TOKEN", "1:a"), ("ADMIN_ID", " 42 ")]).unwrap();
    assert_eq!(config.admin_id, Some(42));
}

#[test]
fn an_admin_that_is_not_a_number_is_refused() {
    let error = config(&[("BOT_TOKEN", "1:a"), ("ADMIN_ID", "@v_hlumak")]).err().unwrap();
    assert!(error.to_string().contains("ADMIN_ID"), "{error}");
}
```

- [ ] **Step 2: Run** `cargo test config::` — expected: the three new tests fail to compile (`admin_id` missing).
- [ ] **Step 3: Implement.** `ADMIN_ID` parsed like `API_ID` (trimmed, error text `ADMIN_ID must be a number: your numeric Telegram id, not a username`). Add the field and `is_admin` to `App`; pass `config.admin_id` in `main.rs::start`; when it is `None`, `warn!("ADMIN_ID is not set: the bot is open to everyone")`. Add the two helpers and `ADMIN` to `src/testing.rs`; `testing::app` passes `None`.
- [ ] **Step 4: Document.** `.env.example`: a commented block

```
# Your numeric Telegram id (ask @userinfobot for it). With it set, the bot serves
# only the groups and people you approve, and /admin in your private chat with the
# bot shows the list. Leave it out and the bot is open to everyone.
#ADMIN_ID=123456789
```

  and a matching row in the README settings table (required: no).
- [ ] **Step 5: Run** `cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked` — expected: all pass.
- [ ] **Step 6: Commit** — `Read the owner's id from the settings`.

---

### Task 2: The access list in the store

**Files:**
- Modify: `src/store.rs` (tests in the same file, next to the existing ones)

**Interfaces:**
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status { Pending, Allowed, Denied }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access { pub chat_id: i64, pub title: String, pub status: Status }
impl Access { pub fn is_group(&self) -> bool /* chat_id < 0 */ }

impl Store {
    /// The row of the chat, if it has one.
    pub async fn access(&self, chat_id: i64) -> Result<Option<Access>>;
    /// Records the chat as pending. `false` when it already had a row (nothing changes).
    pub async fn request_access(&self, chat_id: i64, title: &str) -> Result<bool>;
    /// Changes the status of a chat that has a row. `false` when it has none.
    pub async fn set_access(&self, chat_id: i64, status: Status) -> Result<bool>;
    /// Deletes the row. `false` when there was none.
    pub async fn forget_access(&self, chat_id: i64) -> Result<bool>;
    pub async fn rename_access(&self, chat_id: i64, title: &str) -> Result<()>;
    /// Carries the row of `from` over to `to` (a group that became a supergroup).
    pub async fn move_access(&self, from: i64, to: i64) -> Result<()>;
    /// Every row: pending first, then allowed, then denied; within each, groups
    /// before people, then by title.
    pub async fn access_list(&self) -> Result<Vec<Access>>;
}
```

- Table: `access (chat_id INTEGER PRIMARY KEY, title TEXT NOT NULL DEFAULT '', status TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT (unixepoch()))`, status stored as `pending` / `allowed` / `denied`.
- Seed: in `Store::open`, after the schema, when `PRAGMA user_version` is `0`: insert as `allowed` (empty title, `INSERT OR IGNORE`) every distinct negative `chat_id` found in `tag_messages`, `sticker_packs` and `game_optouts`, then set `PRAGMA user_version = 1`. It must run once only: a group removed later must not come back on restart.

- [ ] **Step 1: Write the failing tests** (each opens a store in a `tempfile::tempdir()`):

```rust
#[tokio::test]
async fn a_chat_is_unknown_until_it_asks() {
    assert_eq!(store.access(-100).await.unwrap(), None);
    assert!(store.request_access(-100, "Group").await.unwrap());
    let access = store.access(-100).await.unwrap().unwrap();
    assert_eq!((access.title.as_str(), access.status), ("Group", Status::Pending));
    assert!(access.is_group());
}

#[tokio::test]
async fn asking_twice_records_one_request_and_keeps_the_decision() {
    assert!(store.request_access(5, "Ann").await.unwrap());
    assert!(store.set_access(5, Status::Denied).await.unwrap());
    assert!(!store.request_access(5, "Ann").await.unwrap());
    assert_eq!(store.access(5).await.unwrap().unwrap().status, Status::Denied);
}

#[tokio::test]
async fn a_decision_about_an_unknown_chat_changes_nothing() {
    assert!(!store.set_access(-100, Status::Allowed).await.unwrap());
    assert!(!store.forget_access(-100).await.unwrap());
    assert_eq!(store.access_list().await.unwrap(), vec![]);
}

#[tokio::test]
async fn the_list_puts_requests_first_and_groups_before_people() {
    // rows: 5 "Ann" allowed, -100 "B group" allowed, -200 "A group" pending, 6 "Bob" denied
    let order: Vec<i64> = store.access_list().await.unwrap().iter().map(|a| a.chat_id).collect();
    assert_eq!(order, [-200, -100, 5, 6]);
}

#[tokio::test]
async fn a_group_that_becomes_a_supergroup_keeps_its_access() {
    // -100 allowed, then move_access(-100, -1001)
    assert_eq!(store.access(-100).await.unwrap(), None);
    assert_eq!(store.access(-1001).await.unwrap().unwrap().status, Status::Allowed);
}

#[tokio::test]
async fn groups_the_bot_already_serves_are_allowed_once() {
    // Open a store, save a tag message for -100 and a pack for -200, then simulate the
    // old version: `DELETE FROM access; PRAGMA user_version = 0` through a second
    // libsql connection to the same file. Reopen:
    assert_eq!(reopened.access(-100).await.unwrap().unwrap().status, Status::Allowed);
    assert_eq!(reopened.access(-200).await.unwrap().unwrap().status, Status::Allowed);
    // Forget -100, reopen again: it stays forgotten.
    assert_eq!(again.access(-100).await.unwrap(), None);
}
```

- [ ] **Step 2: Run** `cargo test store::` — expected: compile failure on the new names.
- [ ] **Step 3: Implement** the table, the seed and the methods as specified above. `request_access` is one `INSERT … ON CONFLICT (chat_id) DO NOTHING` whose affected-row count is the answer (this is what makes concurrent requests safe).
- [ ] **Step 4: Run** the three CI commands — expected: all pass.
- [ ] **Step 5: Commit** — `Keep the list of who may use the bot`.

---

### Task 3: The gate and the request to the owner

**Files:**
- Create: `src/handlers/access.rs`
- Modify: `src/handlers/mod.rs`, `src/app.rs` (first lines of `route`), `src/texts.rs`

**Interfaces:**
- Consumes: Task 1 (`App::admin_id`, `App::is_admin`, test helpers), Task 2 (store methods).
- Produces:

```rust
/// Whether the message may be handled. For a chat seen for the first time it
/// records the request and tells the owner (and, privately, the stranger).
pub async fn admit(app: &App, message: &Message) -> Result<bool>;

/// The two buttons under a request, also used by the panel. `origin` is
/// `"ask"` under a request and `"panel"` in the panel.
pub fn decision_buttons(origin: &str, access: &Access) -> Vec<InlineKeyboardButton>;
```

- Callback data format (Task 4 parses it): `<origin>:<action>:<chat_id>` with origin `ask` | `panel` and action `allow` | `deny` | `remove`, e.g. `ask:allow:-100`.
- Texts (exact copy, add to `src/texts.rs`):

```rust
pub const ACCESS_BY_APPROVAL: &str =
    "Бот працює лише з дозволу власника. Я передав йому ваш запит і напишу, щойно він відповість.";
pub const ACCESS_GRANTED: &str = "✅ Доступ надано. Надішліть /about, щоб побачити, що я вмію.";
/// HTML; `{title}` is the name of the group.
pub const GROUP_ASKS: &str = "🆕 Група «{title}» хоче користуватися ботом.";
/// HTML; `{who}` is the person who added the bot.
pub const ADDED_BY: &str = "Додав: {who}";
/// HTML; `{who}` is the person.
pub const PERSON_ASKS: &str = "🆕 {who} хоче користуватися ботом.";
pub const ALLOW_BUTTON: &str = "✅ Дозволити";
pub const DENY_BUTTON: &str = "🚫 Відхилити";
pub const DENY_AND_LEAVE_BUTTON: &str = "🚫 Відхилити й вийти";
```

- `{who}` is the first and last name, escaped, followed by ` (@username)` when there is one. The stored title of a person is the same string unescaped; of a group, its title.

**Rules of `admit`, in this order:**
1. `admin_id` is `None` → `true`.
2. Private chat whose sender is the owner → `true`.
3. The chat is neither private nor a group/supergroup → `false`.
4. The message has `left_chat_member` equal to the bot → `forget_access`, `false`.
5. The message has `migrate_to_chat_id` → `move_access(chat, new)`, `false`.
6. Row is `Allowed` → `true`; if the stored title differs from the current one, `rename_access` first.
7. Row is `Pending` or `Denied` → `false`, nothing sent.
8. No row → `request_access`; only when it returns `true`: send the owner the request (HTML, with `decision_buttons("ask", …)`; `ADDED_BY` line only when this message is the bot being added to the group, the adder being `message.from`); in a private chat also reply `ACCESS_BY_APPROVAL` to the stranger. A failure to reach the owner is logged with `warn!` and is not an error. → `false`.

The deny button reads `DENY_AND_LEAVE_BUTTON` for a group and `DENY_BUTTON` for a person.

In `App::route`, before everything else: `if !access::admit(self, message).await? { return Ok(()); }`.

- [ ] **Step 1: Write the failing tests** in `src/handlers/access.rs` (`app_with_admin`, `serve`, `body`, `method` from `crate::testing`):

```rust
#[tokio::test]
async fn without_an_owner_everyone_is_served() {
    // app(): group_message("/about") → 1 request, text == texts::ABOUT
}

#[tokio::test]
async fn an_unknown_group_is_not_answered_and_the_owner_is_asked_once() {
    let telegram = serve(vec![SENT]).await;
    // app_with_admin; handle group_message("/about") twice
    let requests = telegram.requests();
    assert_eq!(requests.len(), 1);
    let sent = body(&requests[0]);
    assert_eq!(sent["chat_id"], ADMIN);
    assert_eq!(sent["text"], "🆕 Група «Group» хоче користуватися ботом.");
    let buttons = &sent["reply_markup"]["inline_keyboard"][0];
    assert_eq!(buttons[0]["callback_data"], "ask:allow:-100");
    assert_eq!(buttons[1]["callback_data"], "ask:deny:-100");
    assert_eq!(buttons[1]["text"], texts::DENY_AND_LEAVE_BUTTON);
    assert_eq!(app.store.access(-100).await.unwrap().unwrap().status, Status::Pending);
}

#[tokio::test]
async fn a_stranger_is_told_to_wait_once() {
    // serve(vec![SENT, SENT]); private_message("привіт") twice
    // requests.len() == 2; one goes to chat 5 with texts::ACCESS_BY_APPROVAL,
    // the other to ADMIN with "🆕 Ann хоче користуватися ботом." and
    // buttons[1]["text"] == texts::DENY_BUTTON
}

#[tokio::test]
async fn an_allowed_group_is_served() {
    // request_access(-100, "Group") + set_access(-100, Allowed); serve(vec![SENT])
    // group_message("/about") → text == texts::ABOUT
}

#[tokio::test]
async fn a_denied_person_hears_nothing() {
    // 5 denied; serve(vec![]); private_message("привіт") → requests == NOTHING
}

#[tokio::test]
async fn the_owner_is_always_served() {
    // serve(vec![SENT]); private_message_from(ADMIN, "/about") → text == texts::ABOUT
}

#[tokio::test]
async fn the_request_names_who_added_the_bot() {
    // a group message whose new_chat_members contains the bot (id 1), from user 5 "Ann"
    // → text == "🆕 Група «Group» хоче користуватися ботом.\nДодав: Ann"
}

#[tokio::test]
async fn a_name_with_markup_is_escaped() {
    // group titled "<b>x</b>" → text contains "&lt;b&gt;x&lt;/b&gt;"
}

#[tokio::test]
async fn an_owner_who_cannot_be_reached_leaves_the_request_pending() {
    // serve(vec![(403, r#"{"ok":false,"error_code":403,"description":"Forbidden"}"#)])
    // group_message("hi") → no panic, status == Pending
}

#[tokio::test]
async fn a_group_the_bot_was_removed_from_is_forgotten() {
    // -100 allowed; message with left_chat_member = bot → access(-100) == None, NOTHING sent
}

#[tokio::test]
async fn a_group_that_becomes_a_supergroup_stays_allowed() {
    // -100 allowed; message with "migrate_to_chat_id": -1001 → access(-1001) is Allowed
}
```

- [ ] **Step 2: Run** `cargo test access::` — expected: compile failure.
- [ ] **Step 3: Implement** `admit`, `decision_buttons` and the gate call as specified. Reuse `telegram::{is_group, is_private, Target}` and `mentions::escape_html`.
- [ ] **Step 4: Run** the three CI commands — expected: all pass, including every pre-existing test.
- [ ] **Step 5: Commit** — `Serve only the chats the owner approved`.

---

### Task 4: The owner's decisions

**Files:**
- Modify: `src/handlers/access.rs`, `src/app.rs` (`handle_callback`), `src/texts.rs`

**Interfaces:**
- Consumes: Task 3's callback data format; `convert::remove` (existing handler of `"remove"`).
- Produces:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action { Allow, Deny, Remove }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press { pub from_panel: bool, pub action: Action, pub chat_id: i64 }
impl Press { pub fn parse(data: &str) -> Option<Self> }

/// Carries out the owner's press. Returns the row as it was before the press, or
/// `None` when the press changed nothing (not the owner, or a stale button).
/// Does not answer the callback and does not edit any message.
pub async fn decide(app: &App, query: &CallbackQuery, press: Press) -> Result<Option<Access>>;

/// A press under a request: decides, rewrites the request into its verdict,
/// answers the callback.
pub async fn answer_request(app: &App, query: &CallbackQuery, press: Press) -> Result<()>;
```

- Texts:

```rust
/// HTML; `{title}` is the group or the person.
pub const ALLOWED_VERDICT: &str = "✅ Дозволено: {title}";
pub const DENIED_VERDICT: &str = "🚫 Відхилено: {title}";
pub const STALE_REQUEST: &str = "Цей запит уже неактуальний.";
```

**Rules of `decide`:**
- `query.from.id` is not the owner → `None`.
- No row for the chat → `None`.
- `Allow`: `set_access(Allowed)`; for a person, send them `ACCESS_GRANTED` (failure logged, not an error).
- `Deny` and `Remove` on a group: `leaveChat` (failure logged, not an error — the bot may already be out), then `forget_access`.
- `Deny` on a person: `set_access(Denied)`. `Remove` on a person: `forget_access` (so they may ask again).

**`answer_request`:** when `decide` returns a row, `editMessageText` on the request message (HTML, no keyboard) with the verdict and the escaped title, then answer the callback with no text; when it returns `None`, answer the callback with `STALE_REQUEST` (for a non-owner: no text) and edit nothing.

**`App::handle_callback`** dispatches on `query.data`: `Press::parse` gives a press with `from_panel == false` → `access::answer_request`; `from_panel == true` → Task 5 (until then, answer the callback with no text); anything else → the existing `convert::remove`, but only when `admin_id` is `None`, or the presser is the owner, or the row of the message's chat is `Allowed`; otherwise just answer the callback with no text.

- [ ] **Step 1: Write the failing tests.** Build the query from JSON with a small local helper `press(from: u64, data: &str) -> CallbackQuery` (message 9 in the private chat `ADMIN`):

```rust
#[test]
fn a_press_is_read_from_its_data() {
    assert_eq!(Press::parse("ask:allow:-100"),
        Some(Press { from_panel: false, action: Action::Allow, chat_id: -100 }));
    assert_eq!(Press::parse("panel:remove:5"),
        Some(Press { from_panel: true, action: Action::Remove, chat_id: 5 }));
    for data in ["remove", "ask:allow", "ask:allow:x", "ask:burn:5", "else:allow:5", ""] {
        assert_eq!(Press::parse(data), None, "{data}");
    }
}

#[tokio::test]
async fn allowing_a_group_opens_it_and_rewrites_the_request() {
    // -100 pending "Group"; serve(vec![SENT, DONE]); handle_callback(press(ADMIN, "ask:allow:-100"))
    // requests: editMessageText (chat_id ADMIN, message_id 9, text "✅ Дозволено: Group",
    // no reply_markup), then answerCallbackQuery; status == Allowed
}

#[tokio::test]
async fn allowing_a_person_tells_them() {
    // 5 pending; serve(vec![SENT, SENT, DONE]) → the first request is sendMessage to chat 5
    // with texts::ACCESS_GRANTED; status == Allowed
}

#[tokio::test]
async fn denying_a_group_leaves_it_and_forgets_it() {
    // -100 pending; serve(vec![DONE, SENT, DONE]) → requests[0] is leaveChat with
    // chat_id -100; edited text "🚫 Відхилено: Group"; access(-100) == None
}

#[tokio::test]
async fn denying_a_person_is_remembered() {
    // 5 pending → status == Denied; no sendMessage to chat 5
}

#[tokio::test]
async fn only_the_owner_decides() {
    // -100 pending; serve(vec![DONE]); press(5, "ask:allow:-100")
    // → one request, answerCallbackQuery without text; status still Pending
}

#[tokio::test]
async fn a_stale_button_says_so() {
    // no row; serve(vec![DONE]); press(ADMIN, "ask:allow:-100")
    // → one request: answerCallbackQuery with text == texts::STALE_REQUEST
}

#[tokio::test]
async fn a_group_that_cannot_be_left_is_still_forgotten() {
    // -100 allowed; leaveChat answers 400 → access(-100) == None
}

#[tokio::test]
async fn the_remove_button_of_a_chat_that_is_not_allowed_does_nothing() {
    // app_with_admin, 5 denied; a "remove" press from user 5 on a message in chat 5
    // → one request: answerCallbackQuery; no deleteMessage
}
```

  The existing `convert` tests of the remove button (run with `app()`, no owner) must keep passing untouched.
- [ ] **Step 2: Run** `cargo test access::` — expected: compile failure.
- [ ] **Step 3: Implement** as specified.
- [ ] **Step 4: Run** the three CI commands — expected: all pass.
- [ ] **Step 5: Commit** — `Let the owner allow or deny a request with a button`.

---

### Task 5: The `/admin` panel

**Files:**
- Create: `src/handlers/admin.rs`
- Modify: `src/handlers/mod.rs`, `src/command.rs`, `src/app.rs`, `src/texts.rs`, `README.md`

**Interfaces:**
- Consumes: `access::{decide, decision_buttons, Press, Action}`, `Store::access_list`.
- Produces:

```rust
/// `/admin`: sends the panel. Only for the owner, only privately.
pub async fn open(app: &App, message: &Message) -> Result<()>;
/// A press in the panel: decides, redraws the panel in place, answers the callback.
pub async fn press(app: &App, query: &CallbackQuery, press: Press) -> Result<()>;
```

- `Command::Admin`, parsed from `admin`; **not** added to `MENU`. Routed as `Some(Command::Admin) if is_private(message) && sender is the owner => admin::open(...)`, and `Some(Command::Admin) => Ok(())` otherwise.
- Texts:

```rust
/// HTML.
pub const PANEL_TITLE: &str = "🔐 <b>Доступ до бота</b>";
pub const PANEL_EMPTY: &str = "Поки що нікого немає: щойно хтось додасть бота до групи або напише йому, запит з’явиться тут.";
pub const PANEL_PENDING: &str = "⏳ Чекають на рішення";
pub const PANEL_GROUPS: &str = "👥 Групи";
pub const PANEL_PEOPLE: &str = "👤 Люди";
pub const PANEL_DENIED: &str = "🚫 Відхилені";
/// `{count}` is how many more there are.
pub const PANEL_MORE: &str = "…і ще {count}";
pub const REMOVED: &str = "Прибрано.";
```

**The panel message** (HTML): `PANEL_TITLE`, then a blank line and, for each non-empty section in the order pending, groups (allowed), people (allowed), denied: the section heading with its count in parentheses and one line per entry, `• <escaped title>` (a seeded group with an empty title shows its chat id). With no rows at all: `PANEL_TITLE`, blank line, `PANEL_EMPTY`, no keyboard.

**The keyboard:** one row per entry, in the same order. A pending entry gets one row of two buttons with the data of `decision_buttons("panel", …)`, but its own labels so the row says whom it is about: the allow button reads `✅ <title>` and the deny button reads `🚫`. Allowed and denied entries: one button `🗑 <title>` with data `panel:remove:<chat_id>`. Titles in buttons are plain text cut to 40 characters. At most 80 entries get rows and lines; when there are more, the text ends with `PANEL_MORE`.

**`press`:** `decide`; then `editMessageText` on the panel message with the freshly rendered panel (an "message is not modified" failure is logged, not an error); then answer the callback: `REMOVED` after a remove or deny that changed something, `STALE_REQUEST` when `decide` returned `None` for the owner, no text otherwise. `App::handle_callback` sends presses with `from_panel == true` here.

- [ ] **Step 1: Write the failing tests:**

```rust
// command.rs
#[test]
fn the_panel_has_a_command_but_stays_out_of_the_menu() {
    assert_eq!(Command::parse("/admin", "multi_bot"), Some(Command::Admin));
    assert!(Command::menu().iter().all(|command| command.command != "admin"));
}

// handlers/admin.rs
#[tokio::test]
async fn the_owner_sees_who_has_access() {
    // -200 "A group" pending, -100 "B group" allowed, 5 "Ann" allowed, 6 "Bob" denied
    // serve(vec![SENT]); private_message_from(ADMIN, "/admin")
    assert_eq!(sent["text"], "🔐 <b>Доступ до бота</b>\n\n\
        ⏳ Чекають на рішення (1)\n• A group\n\n\
        👥 Групи (1)\n• B group\n\n\
        👤 Люди (1)\n• Ann\n\n\
        🚫 Відхилені (1)\n• Bob");
    let rows = sent["reply_markup"]["inline_keyboard"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0][0]["text"], "✅ A group");
    assert_eq!(rows[0][0]["callback_data"], "panel:allow:-200");
    assert_eq!(rows[0][1]["callback_data"], "panel:deny:-200");
    assert_eq!(rows[1][0]["text"], "🗑 B group");
    assert_eq!(rows[1][0]["callback_data"], "panel:remove:-100");
    assert_eq!(rows[3][0]["callback_data"], "panel:remove:6");
}

#[tokio::test]
async fn an_empty_panel_says_so() {
    // text == PANEL_TITLE + "\n\n" + PANEL_EMPTY; no reply_markup
}

#[tokio::test]
async fn nobody_else_gets_the_panel() {
    // 5 allowed; serve(vec![]); private_message("/admin") → NOTHING
    // -100 allowed; a group message "/admin" whose sender is ADMIN → NOTHING
}

#[tokio::test]
async fn a_group_without_a_known_name_is_shown_by_its_id() {
    // row -100 with title "" → line "• -100", button "🗑 -100"
}

#[tokio::test]
async fn removing_a_group_leaves_it_and_redraws_the_panel() {
    // -100 "B group" allowed, 5 "Ann" allowed; serve(vec![DONE, SENT, DONE])
    // press(ADMIN, "panel:remove:-100") → leaveChat(-100); editMessageText whose text has
    // no "B group" and still has "Ann"; answerCallbackQuery text == texts::REMOVED;
    // access(-100) == None
}

#[tokio::test]
async fn a_request_that_never_reached_the_owner_can_be_allowed_from_the_panel() {
    // -100 pending; press(ADMIN, "panel:allow:-100") → status == Allowed
}

#[tokio::test]
async fn a_long_list_is_cut() {
    // 85 allowed groups → 80 keyboard rows, text ends with "…і ще 5"
}
```

- [ ] **Step 2: Run** `cargo test admin:: command::` — expected: compile failure.
- [ ] **Step 3: Implement** as specified.
- [ ] **Step 4: README.** A short section "Who may use the bot": set `ADMIN_ID`, requests arrive privately with buttons, `/admin` lists and removes; the owner must have pressed Start in the bot once to receive requests; groups the bot already served stay allowed.
- [ ] **Step 5: Run** the three CI commands — expected: all pass.
- [ ] **Step 6: Commit** — `Show the owner who has access and let them take it away`.

---

## After the last task

The feature is inert until `ADMIN_ID` is in `/opt/ultra-telegram-bot/.env` on the server. The owner adds it (their numeric id, from @userinfobot) and presses Start in the bot before the deploy, so the first requests can reach them.
