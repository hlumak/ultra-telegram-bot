# UNO Mini App Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `/uno` in a group opens a live UNO game for its members, in a Telegram Mini App.

**Architecture:** One Cargo workspace: the bot stays at the root, `uno/` is a web server with the games and the page, `uno-link/` holds the types of the two local HTTP calls between them. The web server asks, the bot answers; the token and the database stay with the bot.

**Tech Stack:** Rust 2024, tokio (one thread), axum 0.8 with WebSockets, hmac 0.13 and sha2 0.11, getrandom 0.4, fastrand; plain HTML, CSS and JavaScript modules; tokio-tungstenite 0.30 in tests.

**Spec:** `docs/superpowers/specs/2026-12-22-uno-mini-app-design.md`

**Execution:** native, in the session that wrote the plan (the owner: "write the plan and start building").

## Global Constraints

- Without `UNO_APP` the bot behaves exactly as before; `/uno` is then an ordinary message.
- The web server never holds the bot's token, reads no `bot.db`, and speaks only over the loopback. Both programs refuse any other listening address.
- `UNO_SECRET` is at least 32 characters. Defaults: bot `127.0.0.1:7201`, web `127.0.0.1:7200`, games in `data/uno`.
- 2 to 10 players, 7 cards, 108 cards, 60 s a turn, 2 misses in a row and out, catching from 2 s, a seat kept for 30 s, a lobby for 30 min, a finished table for 1 h, a report every 5 min; the bot drops a table after 15 min of silence, or 30 min when nobody ever opened it; an edit at most every 3 s.
- Nobody is ever sent another player's cards.
- Text for people is Ukrainian. The bot's is in `src/texts.rs`, the page's in `uno/page/text.js`.
- The repository is public: no server address, no real host name, no secrets.
- Must pass: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` (pedantic), `cargo test --workspace --locked`. `unsafe` is forbidden.
- Tests have sentence-like names. Commit messages are a plain sentence and end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. Nothing is pushed: a push to `main` deploys.

## Review Focus

1. A double tap on a card, or a tap that arrives after the turn passed: nothing happens and no second card is lost. (Task 3)
2. A phone locked mid-turn, then opened: the page comes back by itself with the right hand and clock. (Tasks 4, 6)
3. A name with `<b>`, emoji or right-to-left marks: shown as text in the group message and on the page, and breaks neither. (Tasks 5, 6)
4. The same person on a phone and a computer at once: one seat, both show it, closing one does not give up the seat. (Task 3)
5. Everyone holds so many cards that the deck and the pile are empty: drawing gives nothing and the turn passes, no panic. (Task 2)

## File Structure

- `uno-link/src/lib.rs`: the calls' types, `SECRET_HEADER`, paths, `loopback`, `check_secret`, `same_secret`, `is_code`.
- `uno/src/cards.rs`, `uno/src/rules.rs`: the deck; the game. No clock, no network.
- `uno/src/table.rs`: one table through its rounds: seats, clocks (`now` is passed in), what each person sees.
- `uno/src/room.rs`: the task that owns a table: connections, saving, reporting.
- `uno/src/bot.rs`: the client of the two calls. `uno/src/web.rs`: HTTP, WebSocket, limits. `uno/src/files.rs`: games on disk. `uno/src/config.rs`, `uno/src/lib.rs`, `uno/src/main.rs`.
- `uno/page/`: `index.html`, `style.css`, `app.js` (start, screens), `net.js` (connection), `cards.js` (card art), `text.js`.
- `uno/examples/dev_bot.rs`: the stand-in for the bot.
- `src/init_data.rs`: checking what Telegram signed. `src/handlers/uno.rs`: `/uno`, the group's message, the answers to both calls. `src/link.rs`: the bot's listener.

---

### Task 1: The workspace and the shared types

**Files:** Create `uno-link/{Cargo.toml,src/lib.rs}`. Modify `Cargo.toml` (`[workspace]` with members and default members `.`, `uno-link`, later `uno`; lints move to `[workspace.lints]`), `.github/workflows/ci.yaml` (`--all`/`--workspace`).

**Interfaces, produces:**
```rust
pub const SECRET_HEADER: &str = "x-uno-secret";
pub const ENTER: &str = "/enter"; pub const TABLE: &str = "/table"; pub const HEALTH: &str = "/health";
pub struct EnterRequest { pub code: String, pub init_data: String }
pub enum EnterAnswer { Welcome { user_id: u64, name: String, host_id: Option<u64>, round: u32 }, Refused { reason: Refusal } }
pub enum Refusal { Expired, UnknownTable, NotAMember, NotServed }
pub struct TableReport { pub code: String, pub round: u32, pub stage: Stage }
pub enum Stage { Waiting { players: Vec<String> }, Playing { players: Vec<String> }, Finished { places: Vec<Place> }, Closed }
pub struct Place { pub place: u32, pub name: String, pub cards: Option<u32> } // None: left the game
pub enum TableAnswer { Ok, Gone }
pub fn loopback(address: &str) -> Result<SocketAddr, String>;
pub fn check_secret(secret: &str) -> Result<(), String>;
pub fn same_secret(given: &[u8], expected: &[u8]) -> bool; // constant time for equal lengths
pub fn is_code(code: &str) -> bool; // 22 characters of A-Z a-z 0-9 _ -
```

- [ ] Tests: `an_answer_reads_back_as_it_was_written` (each variant through JSON, tags in snake case), `only_loopback_addresses_are_taken` (`127.0.0.1:1`, `[::1]:1` yes; `0.0.0.0:1`, `10.0.0.1:1`, `x` no), `a_short_secret_is_refused` (31 no, 32 yes), `a_code_is_22_safe_characters` (`../` and 21 or 23 characters no).
- [ ] See them fail, implement, see them and the bot's own tests pass, commit.

### Task 2: The rules

**Files:** Create `uno/Cargo.toml`, `uno/src/{lib.rs,cards.rs,rules.rs}`.

**Interfaces, produces:**
```rust
pub struct Card(u8);            // its place in a new deck, 0..108; color() -> Option<Color>, face() -> Face
pub enum Color { Red, Yellow, Green, Blue }
pub enum Face { Number(u8), Skip, Reverse, DrawTwo, Wild, WildDrawFour }
pub enum Move { Play { card: Card, color: Option<Color> }, Draw, Pass, Uno, Catch { player: u64 }, Leave }
pub enum Event { Played {..}, Drew { player, count }, Skipped { player }, Reversed, Called { player }, Caught { player, by }, Reshuffled, Out { player }, Won { player } }
impl Game {
    pub fn deal(players: Vec<(u64, String)>, rng: &mut Rng) -> Game;
    pub fn act(&mut self, player: u64, action: Move, rng: &mut Rng) -> Result<Vec<Event>, Refused>;
    pub fn time_out(&mut self, rng: &mut Rng) -> Vec<Event>;
    pub fn fits(&self, player: u64, card: Card) -> bool;
    pub fn places(&self) -> Vec<(u32, u64, Option<u32>)>;   // place, player, cards left
}
```
`Refused` says why a move was not taken. A refused move changes nothing. `places` puts the winner first, the rest by cards left with shared places, those who left last (first to leave, last place).

- [ ] Tests, one per rule of the spec, among them: the deck's make-up; the first card is a number; the drawn card is the only one playable; a drawn card that does not fit passes the turn; Reverse skips with two players; Wild Draw Four refused with a card of the colour in hand; a last Draw Two still makes the next draw; calling before and after the card; catching costs two and ends with the next move; an empty deck is made of the pile without its top; `nothing_left_to_draw_passes_the_turn` (Review Focus 5); two misses in a row are out, a move between them starts the count anew; the last one left wins.
- [ ] `random_games_keep_all_cards_and_end`: 300 seeded games of 2 to 10 players with random legal and illegal moves, time-outs and leaving; after every step the 108 cards are each in one place and the turn belongs to somebody in the game; every game ends within 20,000 steps.
- [ ] Fail, implement, pass, commit.

### Task 3: The table

**Files:** Create `uno/src/table.rs`.

**Interfaces, consumes** Task 1's `TableReport`, Task 2's `Game`. **Produces:**
```rust
impl Table {  // Serialize + Deserialize; clocks are not stored
    pub fn open(code: String, host: Option<u64>, round: u32, now: Instant) -> Table;
    pub fn restored(self, now: Instant) -> Table;         // clocks start anew
    pub fn enter(&mut self, id: u64, name: String, host: Option<u64>, now: Instant) -> String; // the person's key
    pub fn who(&self, key: &str) -> Option<u64>;
    pub fn connected(&mut self, id: u64); pub fn disconnected(&mut self, id: u64, now: Instant);
    pub fn act(&mut self, id: u64, action: Action, now: Instant) -> Result<(), Refused>;
    pub fn tick(&mut self, now: Instant) -> bool;         // whether anything changed
    pub fn wake_at(&self) -> Option<Instant>;
    pub fn view(&self, id: u64, now: Instant) -> View;    // Serialize; what this person may see
    pub fn report(&self) -> TableReport; pub fn is_closed(&self) -> bool;
}
pub enum Action { Start, Sit, Leave, Play { step: u64, card: Card, color: Option<Color> }, Draw { step: u64 }, Pass { step: u64 }, Uno, Catch { player: u64 } }
```
`step` grows with every card played, drawn or passed, a time-out included; a move with another `step` is refused as `Late`. `Sit` takes a free seat, and on a finished table opens the next round with the person as its host.

- [ ] Tests: who may start (the host; without them, the first seated; not alone); the eleventh watches; a seat lasts 30 s of absence; `two_connections_hold_one_seat` (Review Focus 4); `a_second_tap_does_nothing` (Review Focus 1); a turn times out at 60 s and not before, a drawn card does not add time; catching is refused before 2 s; a view holds no hand but the person's own (search the JSON for every other card id), a watcher's holds none; a lobby closes after 30 min, a result after 1 h; a table written to JSON and read back goes on with a full turn; `Sit` after a game starts the next round.
- [ ] Fail, implement, pass, commit.

### Task 4: The web server

**Files:** Create `uno/src/{room.rs,bot.rs,web.rs,files.rs,config.rs,main.rs}`, `uno/tests/server.rs`, `uno/examples/dev_bot.rs`, a first `uno/page/index.html`.

**Interfaces, consumes** Tasks 1 and 3. **Produces** the page's protocol, JSON text messages with a `type`:
- to the server: first `enter {code, init_data}` or `back {code, key}`; then `start`, `sit`, `leave`, `play {step, card, color}`, `draw {step}`, `pass {step}`, `uno`, `catch {player}`.
- to the page: `wait` (the bot does not answer yet), `welcome {key, you}`, `refused {reason}`, `table {…view}`, `nope {reason}`, `closed`.

`uno::serve(listener: TcpListener, config: Config, stop: impl Future) -> Result<()>` runs the whole server, so that the tests start the real one.

- [ ] Tests against a stand-in bot and real WebSockets: two people enter, start and play, and each sees only their own hand; every refusal reaches the page; a page comes back with its key while the bot is down (Review Focus 2); a server started again on the same folder goes on with the game; a failed report is repeated and carries the latest state; `gone` closes the table; another site's `Origin` is refused; a message over 2 KB after entering, and more than 20 a second, end the connection; the page's headers carry the content policy; a fourth connection of one person closes the oldest.
- [ ] Fail, implement, pass. By hand: `cargo run --example dev_bot -p uno` and the server answer in a browser. Commit.

### Task 5: The bot's side

**Files:** Create `src/init_data.rs`, `src/handlers/uno.rs`, `src/link.rs`. Modify `src/{app,command,config,main,store,telegram,testing,texts}.rs`, `src/handlers/{mod,about,admin}.rs`, `.env.example`.

**Interfaces, consumes** Task 1. **Produces:**
```rust
// init_data.rs
pub struct Key([u8; 32]); impl Key { pub fn of(token: &str) -> Key }
pub struct Opened { pub user_id: u64, pub first_name: String, pub start_param: String }
pub fn check(init_data: &str, key: &Key, now: i64) -> Result<Opened, Invalid>; // Invalid::{Forged, Expired}
// store.rs: one row per group, its newest table
pub struct UnoTable { chat_id, thread_id, message_id, code, host_id: Option<u64>, round: u32, stage: Option<Stage>, heard_at: i64 }
impl Store { uno_table(chat_id), uno_table_by_code(&str), set_uno_table(&UnoTable) }
// link.rs
pub async fn listen(app: Arc<App>) -> Result<Option<Link>>; impl Link { pub async fn stop(self) }
```
The signed text is every field but `hash`, sorted, `key=value` joined with `\n`. `getChatMember` saying left, kicked, restricted and not a member, or that there is no such member is `NotAMember`; any other failure lets the person in.

- [ ] Tests: `init_data` good, changed, 24 h and 1 s old, signed with another token, without a hash; `/uno` posts a message with the link and saves the table; in a private chat and with the web server down it says so; without settings it is an ordinary message; a second `/uno` posts the same table anew and strips the old button; `/enter` for each refusal and the welcome; a report redraws the message once, the same report does not, a burst ends with the last state; a new round posts a new message; a name `<b>Ann</b>` arrives escaped (Review Focus 3); a call without the secret gets 401; `gone` for a replaced table and for a group no longer served; the menu and `/about` have `/uno` only when set up; `UNO_APP` without `UNO_SECRET` is an error.
- [ ] Fail, implement, pass, commit.

### Task 6: The page

**Files:** Write `uno/page/*`. Read the frontend-design and modern-web-guidance skills first.

**Interfaces, consumes** Task 4's protocol and `View`.

- [ ] Build the four screens of the spec, the card art, the colour picker, "УНО!" and "Спіймати!", the clock, reconnecting (at once when the page is shown again, else after 1, 2, 4… 15 s), motion and vibration.
- [ ] In a browser with the stand-in bot: a full game between three tabs; 320 px, a phone and a wide window; 20 cards in hand and 10 players; a server restart mid-game; a name with markup and right-to-left marks (Review Focus 3); reduced motion; no errors in the console, the content policy included. Commit.

### Task 7: Running it

**Files:** Create `deploy/ultra-uno.service`. Modify `deploy/deploy.sh`, `.github/workflows/{ci,deploy}.yaml`, `README.md`.

- [ ] `deploy.sh` takes a tar of exactly `ultra-potuzhniy-bot` and `ultra-uno`, or a lone binary as before; replaces and restarts only what changed; checks the bot's log line and the web server's `/health`; puts both back when either fails; leaves `ultra-uno` out while its service is not installed.
- [ ] Try the script in a Debian container with stand-ins for `systemctl` and `journalctl`: both changed, one changed, a lone binary, no service, a web server that does not come up, a foreign file in the archive.
- [ ] README: what the game is, the settings, trying it locally, the one-time steps (Tailscale Funnel, @BotFather, the user, the service). Commit.

### Task 8: The whole

- [ ] The three commands of Global Constraints, a release build, and a fresh review of the whole branch; fix what it finds.
- [ ] Hand over: what was checked and how, what only real Telegram can show, the one-time steps.
