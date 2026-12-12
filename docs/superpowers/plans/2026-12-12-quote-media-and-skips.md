# Quote Stickers: Skips and Painted Media Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `/q 3 2` leaves messages out of a quote, and the sticker paints what each message holds (photo, round video, sticker, voice, file, poll…) instead of a label.

**Architecture:** The renderer (`src/quote.rs`) takes a `Content` enum per message instead of a text and stays free of Telegram and the network. The handler (`src/handlers/quote.rs`) parses the command, turns a Bot API `Message` into `Content` and fetches preview files; `Members::messages` (`src/members.rs`) does the same for neighbors over MTProto.

**Tech Stack:** Rust 2024, frankenstein 0.54 (Bot API), grammers-client 0.12 (MTProto), tiny-skia, cosmic-text, zune-jpeg, image-webp.

**Spec:** `docs/superpowers/specs/2026-12-12-quote-media-and-skips-design.md`

## Global Constraints

- `/q`, `/q 3`, `/q -3` keep their meaning. The span is at most 10 either way.
- The sticker is a still WebP, at most 512 px on its longer side.
- No new native dependencies, no video decoding. Only JPEG (`zune-jpeg`) and WebP (`image-webp`) are decoded. `futures-util` may become a direct dependency (it is already in `Cargo.lock`).
- A sticker always comes: a picture that cannot be fetched or read is replaced by the label used today (`texts::QUOTED_*`).
- Formatting inside text and custom emoji stay plain.
- `src/quote.rs` uses no Telegram types and does no I/O.
- User-facing text is Ukrainian and lives in `src/texts.rs`.
- Must pass, as CI runs them: `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings` (pedantic is on), `cargo test --locked`. `unsafe` is forbidden.
- Tests follow the existing style: sentence-like names, the renderer checked by pixels (`count`, `pixel_at` helpers in `src/quote.rs` tests), the handler against the fake Bot API (`crate::testing::serve`).
- Commit messages follow the repo's style (a plain sentence) and end with `Co-Authored-By: Claude Mythos 5.2 <noreply@anthropic.com>`.

## Review Focus

1. A photo sent under a spoiler (`has_media_spoiler`) must not be revealed: it is drawn as its label. (Task 5)
2. A picture of extreme proportions (20×2000, 2000×20) or ten photos in one quote: the sticker still renders within 512×512 and nothing panics. (Task 2)
3. Junk after the span (`/q 3 2 2 9 -1 abc 0`): repeated, out-of-range and non-numeric positions are ignored. (Task 1)
4. An animated or video sticker that has no thumbnail, and a preview whose download times out: label, and the sticker is still sent. (Task 5)
5. A poll with 10 options of 100 characters, a file with a 200-character name: text is shortened, the sticker renders. (Task 4)

---

## File Structure

- `src/quote.rs` — grows `Content`, `Image`, `Icon`, `clock`, `size`; layout and drawing per variant. It is already 955 lines; Task 2 moves its tests' shared helpers nowhere, but **splits drawing of content into `src/quote/content.rs`** (`src/quote.rs` becomes `src/quote/mod.rs`): `mod.rs` keeps the types, `render`, `Pen`, author/name/tag drawing; `content.rs` holds measuring and drawing of each `Content` variant and the image decoders.
- `src/handlers/quote.rs` — command parsing (`span`, `left_out`, `chosen`), `content` (Bot API message → `Content` + file to fetch), fetching.
- `src/members.rs` — `Fetched.text` replaced by `Fetched.content`.
- `src/texts.rs` — new labels and units; `QUOTE_USAGE` and help.
- `README.md` — the `/q` rows and the paragraph that says quotes show plain text.

---

### Task 1: Leave messages out of a span

**Files:**
- Modify: `src/handlers/quote.rs` (and its tests), `src/texts.rs`, `README.md`, `src/command.rs` (test only)

**Interfaces:**
- Produces (private to the handler):
  - `fn span(command: &str) -> i32` — unchanged.
  - `fn left_out(command: &str) -> Vec<usize>` — every word after the span that parses as a number ≥ 1, as written (range is checked by `chosen`).
  - `fn chosen(replied: i32, span: i32, left_out: &[usize], command: i32) -> Vec<i32>` — the ids of the span in ascending order (`replied..replied+|span|` forward, `replied-|span|+1..=replied` back), without those whose 1-based position is in `left_out`, and without ids outside `1..command`. Replaces `around`.

- [ ] **Step 1: Write the failing tests** in `src/handlers/quote.rs` tests, replacing `a_span_reaches_forward_or_back_but_never_to_the_command`:

```rust
#[test]
fn the_numbers_after_the_span_are_positions_to_leave_out() {
    assert_eq!(left_out("/q 3 2"), [2]);
    assert_eq!(left_out("/q 5 2 4"), [2, 4]);
    assert_eq!(left_out("/q 3"), [] as [usize; 0]);
    assert_eq!(left_out("/q"), [] as [usize; 0]);
    assert_eq!(left_out("/q 3 2 2 9 -1 abc 0"), [2, 2, 9]);
}

#[test]
fn a_span_reaches_forward_or_back_without_what_is_left_out() {
    assert_eq!(chosen(50, 1, &[], 60), [50]);
    assert_eq!(chosen(50, 3, &[], 60), [50, 51, 52]);
    assert_eq!(chosen(50, -3, &[], 60), [48, 49, 50]);
    assert_eq!(chosen(50, 3, &[2], 60), [50, 52]);
    assert_eq!(chosen(50, -3, &[1], 60), [49, 50], "positions count from the top");
    assert_eq!(chosen(50, 5, &[2, 4], 60), [50, 52, 54]);
    assert_eq!(chosen(50, 3, &[2, 2, 9], 60), [50, 52], "junk is ignored");
    assert_eq!(chosen(58, 5, &[], 60), [58, 59], "the command is not quoted");
    assert_eq!(chosen(2, -5, &[], 60), [1, 2], "ids start at one");
    assert_eq!(chosen(50, 1, &[1], 60), [] as [i32; 0]);
}
```

Also a handler test `leaving_out_every_message_answers_with_the_usage`: `/q 1 1` in reply to a message → one `sendMessage` whose text is `texts::QUOTE_USAGE`, no `sendSticker` (model it on the existing test for `/q` without a reply).

- [ ] **Step 2:** `cargo test --locked quote` — FAIL: `left_out`, `chosen` not found.

- [ ] **Step 3: Implement** `left_out` and `chosen`, delete `around`, and rework `make`:
  the replied message is quoted only if its id is in `chosen`; `neighbors` receives the chosen ids other than the replied one (it no longer computes ids itself, signature `neighbors(app, message, ids: &[i32])`); if `chosen` is empty, or nothing is left after fetching, answer `texts::QUOTE_USAGE`.

- [ ] **Step 4: Texts.** In `src/texts.rs` set

```rust
pub const QUOTE_USAGE: &str = "Надішліть /q у відповідь на повідомлення, з якого зробити стікер. \
/q 3 — разом із двома наступними, /q -3 — із двома попередніми, \
/q 3 2 — три повідомлення без другого.";
```

and add `/q 3 2 — три без другого` to the help line at `src/texts.rs:11-12`. In `README.md` add under the `/q 3` bullet (line ~32): "`/q 3 2` takes three and leaves the second out; any numbers after the first are positions to skip, counted from the top", and change the table row to `` `/q [n] [skip…]` ``. Add `assert_eq!(Command::parse("/q 3 2", BOT), Some(Command::Quote));` next to `src/command.rs:139`.

- [ ] **Step 5:** `cargo test --locked` — PASS. `cargo clippy --all-targets --locked -- -D warnings` — clean.

- [ ] **Step 6: Commit** — "Let /q leave messages out of a span".

---

### Task 2: The renderer takes content, and paints a picture

**Files:**
- Move: `src/quote.rs` → `src/quote/mod.rs`
- Create: `src/quote/content.rs`
- Modify: `src/handlers/quote.rs` (only to keep compiling: `Quote { author, content: Content::Text(text) }`), `src/texts.rs`

**Interfaces:**
- Produces, all `pub` in `crate::quote`, all `#[derive(Debug, Clone, PartialEq, Eq)]`:

```rust
pub struct Quote { pub author: Author, pub content: Content }

/// A picture as Telegram keeps it (JPEG or WebP), and the words that stand
/// in for it when it is empty or cannot be read.
pub struct Image { pub bytes: Arc<[u8]>, pub label: String }

pub enum Content {
    Text(String),
    /// A photo, or the preview of a video or a GIF. `badge` is written over
    /// its corner ("▶ 0:12", "GIF"); `caption` may be empty.
    Picture { image: Image, badge: Option<String>, caption: String },
    /// A video message: the preview in a circle, no bubble.
    Round { image: Image, badge: Option<String> },
    /// A sticker, no bubble.
    Sticker { image: Image },
    /// Bars of 0..=31, any number of them; empty draws a flat line of bars.
    Voice { waveform: Vec<u8>, duration: String },
    /// An icon, a line and a smaller line under it (which may be empty).
    Card { icon: Icon, title: String, detail: String },
    Poll { question: String, options: Vec<String> },
}

pub enum Icon { Audio, File, Place, Contact, Other }  // also Copy

/// "0:07", "12:34", "1:02:03".
pub fn clock(seconds: u32) -> String;
/// "512 Б", "1,4 КБ", "20 МБ", "1,2 ГБ": one decimal below 10, none from 10 up, 1024-based.
pub fn size(bytes: u64) -> String;
```

- Layout rules this task fixes (natural scale, before the sticker scale is applied; add as constants in `content.rs`):
  - `PICTURE_MAX: f32 = LINE_WIDTH` (340), `PICTURE_MIN: f32 = 120.0`. A picture is drawn at its pixel width clamped to `PICTURE_MIN..=PICTURE_MAX`, height by proportion, then height clamped to `40.0..=1.25 × width`; what does not fit is cropped from the middle (cover, not squeeze).
  - The picture sits inside the bubble's padding with corners of radius 10; the name stands above it, the caption (same style as text) under it with a gap of 6.
  - The badge: a pill of black at alpha `0x99`, 6 from the picture's top-left corner, text in `TAG_SIZE`, white.
  - An `Image` that is empty or not a readable JPEG/WebP: the message is laid out as text — the caption if there is one, else `image.label`.
  - A WebP with transparency is drawn over the bubble as is.

- [ ] **Step 1: Move** `src/quote.rs` to `src/quote/mod.rs`; `cargo test --locked quote` still passes. No commit yet.

- [ ] **Step 2: Write the failing tests** in `src/quote/mod.rs` tests. Change the `quote` helper to build `Content::Text`. Add a helper `fn jpeg(width: u32, height: u32, color: [u8; 3]) -> Vec<u8>`: there is no JPEG encoder in the tree, so pictures in tests are WebP made with `image_webp::WebPEncoder` (as the existing `emoji` helper does) — name the helper `picture(width, height, color: [u8; 4])` — plus the existing `src/fixtures/red.jpg` for the JPEG path. Tests:

```rust
#[test]
fn a_photo_is_painted_inside_the_bubble() {
    let green = [0, 200, 0, 255];
    let shown = render(&[with_content(quote(1, "Ann", ""), Content::Picture {
        image: Image { bytes: picture(300, 200, green).into(), label: "🖼 Фото".into() },
        badge: None,
        caption: String::new(),
    })]).unwrap();
    assert!(count(&shown, green) > 20_000);
}

#[test]
fn a_jpeg_photo_is_painted_too()            // fixtures/red.jpg: many pixels near pure red
#[test]
fn the_caption_stands_under_the_photo()     // taller than without a caption, and white pixels appear below the last green row
#[test]
fn the_badge_darkens_a_corner_of_the_picture() // with badge Some("▶ 0:12"): pixel_at just inside the picture's top-left is not `green`; without: it is
#[test]
fn a_picture_that_cannot_be_read_gives_way_to_its_label() // bytes b"junk" renders byte-for-byte the same sticker as Content::Text("🖼 Фото"); with a caption, the same as Content::Text(caption)
#[test]
fn an_empty_picture_gives_way_to_its_label()   // bytes empty
#[test]
fn pictures_of_any_shape_fit_the_sticker() {
    for (width, height) in [(20, 2000), (2000, 20), (1, 1), (4000, 4000)] {
        let ten: Vec<Quote> = /* ten quotes, alternating two authors, each this picture */;
        let shown = render(&ten).unwrap();
        assert!(shown.width <= 512 && shown.height <= 512, "{width}×{height}");
    }
}
#[test]
fn seconds_are_written_as_a_clock() {
    assert_eq!(clock(7), "0:07"); assert_eq!(clock(754), "12:34"); assert_eq!(clock(3723), "1:02:03");
}
#[test]
fn a_size_is_written_in_the_unit_that_fits() {
    assert_eq!(size(512), "512 Б"); assert_eq!(size(1434), "1,4 КБ");
    assert_eq!(size(20 * 1024 * 1024), "20 МБ"); assert_eq!(size(1_288_490_189), "1,2 ГБ");
}
```

- [ ] **Step 3:** `cargo test --locked quote` — FAIL to compile (`Content`, `Image` unknown).

- [ ] **Step 4: Implement.**
  - Types and `clock`, `size` in `mod.rs`; units `"Б"`, `"КБ"`, `"МБ"`, `"ГБ"` as `texts::UNITS: [&str; 4]`.
  - In `content.rs`: `pub(super) enum Placed` (one variant per way of drawing; this task: `Text(Block)`, `Picture { pixels: Pixmap, width, height, badge: Option<Block>, caption: Option<Block> }`) with `fn place(pen, content: &Content, decoded: Option<&Pixmap>, scale) -> Placed`, `fn size(&self, scale) -> (f32, f32)` and `fn draw(&mut self, pen, canvas, left, top, scale)`. Move `decode_photo`, `decode_webp` here and add `pub(super) fn decode(image: &Image) -> Option<Pixmap>` (WebP first, then JPEG; premultiply WebP colors for the pixmap as `decode_status` does).
  - `render` decodes every image **once**, before the two layout passes (as it does for statuses), and hands `Layout::new` the decoded pixmaps.
  - `Bubble.text: Block` becomes `Bubble.content: Placed`; bubble width/height come from `Placed::size`. Variants not yet drawn (`Round`, `Sticker`, `Voice`, `Card`, `Poll`) are placed as `Text` of, respectively, `image.label`, `image.label`, `duration`, `title`, `question` until Tasks 3–4.
  - Cover-crop with a `Pattern` shader clipped to the rounded rectangle, as `draw_photo` does for the circle.
  - `LONGEST_TEXT` applies to captions too.

- [ ] **Step 5:** `cargo test --locked` — PASS (all earlier renderer tests untouched in meaning). Clippy clean.

- [ ] **Step 6: Commit** — "Paint a photo inside a quote".

---

### Task 3: Round video messages and stickers, without a bubble

**Files:**
- Modify: `src/quote/mod.rs`, `src/quote/content.rs`

**Interfaces:**
- Consumes: `Content::Round`, `Content::Sticker`, `Placed`, `decode` from Task 2.
- Produces: `Placed::Round { pixels, diameter, badge }`, `Placed::Sticker { pixels, width, height }`, and `fn bare(&self) -> bool` on `Placed` (true for these two).
- Rules: `ROUND: f32 = 200.0` diameter, picture cover-cropped into the circle, the badge pill at the bottom-left inside the circle's box. A sticker is fitted (contain, never enlarged past its pixels) into `STICKER: f32 = 180.0` square. No bubble is filled behind a bare message. When a bare message leads its author's group and has a name, the name (with status and tag) gets a bubble of its own — padded as usual, one line high — directly above the picture, `BETWEEN` apart; the author's photo stands beside that name bubble. An unreadable image falls back to the label as text, in a bubble, as in Task 2.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn a_video_message_is_a_circle_with_no_bubble_behind_it()
// Content::Round with a 240×240 green picture, author named "Ann":
// the pixel at the middle of the circle is green; the four corners of the
// circle's box are fully transparent; the sticker holds BUBBLE-colored
// pixels (the name's bubble) only above the circle's top.
#[test]
fn a_video_message_without_a_name_has_no_bubble_at_all()
// two Round quotes of one author: count(BUBBLE) equals the count with one quote.
#[test]
fn a_sticker_is_painted_as_it_is()
// Content::Sticker, a 512×512 WebP, left half transparent, right half green:
// green pixels present, no BUBBLE-colored pixel under the name bubble,
// transparent pixels inside the sticker's box.
#[test]
fn a_small_sticker_is_not_blown_up()
// a 40×40 sticker covers the same number of green pixels at natural scale as its size implies: fewer than a 180×180 one.
#[test]
fn a_video_message_that_cannot_be_read_gives_way_to_its_label()
// same bytes as rendering Content::Text(label).
```

- [ ] **Step 2:** `cargo test --locked quote` — the new tests FAIL (drawn as label text).
- [ ] **Step 3: Implement** per the rules above. The name bubble for a bare message is laid out by `Layout::new` as part of the same `Bubble` (its height adds to the bubble's box; `draw` fills only the name part).
- [ ] **Step 4:** `cargo test --locked` — PASS. Clippy clean.
- [ ] **Step 5: Commit** — "Paint video messages and stickers in a quote".

---

### Task 4: Voice, cards and polls

**Files:**
- Modify: `src/quote/content.rs`, `src/quote/mod.rs`

**Interfaces:**
- Consumes: `Content::Voice`, `Content::Card`, `Content::Poll`, `Icon`.
- Rules:
  - `MUTED: Color = rgb(0x9A, 0xA4, 0xB5)` for secondary text.
  - **Voice:** a circle of 32 in the author's color with a white play triangle; then 32 bars, each 3 wide with a gap of 2, heights 3..=24 centered on the circle's middle, in the author's color; then the duration in `NAME_SIZE`, `MUTED`. The waveform is resampled to 32 bars (each bar is the largest value of its share of the input); an empty waveform gives bars of height 3.
  - **Card:** a circle of 36 in the author's color holding the icon, drawn in white as paths (note, sheet of paper, map pin, person, three dots — simple shapes, each within an 18×18 box); beside it `title` (semibold, `TEXT_SIZE`, white, one line, cut with "…" via `shortened` to 40 characters) and under it `detail` (`NAME_SIZE`, `MUTED`, one line, 40 characters), omitted when empty and the title then centered on the circle.
  - **Poll:** `question` semibold in `TEXT_SIZE`, shortened to 200 characters; then each option on a line of its own: a ring of 12 (stroke 1.5, `MUTED`), then the option in `TEXT_SIZE`, shortened to 80 characters; at most 10 options.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn a_voice_message_is_a_play_button_and_bars_in_the_color_of_the_author()
// more pixels of the author's color than the same author's Content::Text("0:07") quote has;
// a loud waveform (all 31) colors more pixels than a quiet one (all 0); an empty one renders.
#[test]
fn a_card_shows_an_icon_and_two_lines()
// Card{File,"звіт.pdf","1,4 КБ"}: holds MUTED-ish pixels (the detail) and is taller
// than or equal to the same card with an empty detail, which holds none.
#[test]
fn each_icon_is_a_drawing_of_its_own()
// the five icons give five different stickers.
#[test]
fn a_poll_lists_its_options_under_the_question()
// three options render taller than one.
#[test]
fn long_polls_and_long_file_names_still_fit_the_sticker() {
    let long = "щ".repeat(200);
    let poll = Content::Poll { question: long.clone(), options: vec!["ж".repeat(100); 10] };
    let card = Content::Card { icon: Icon::File, title: long.clone(), detail: long };
    for content in [poll, card] {
        let shown = render(&[with_content(quote(1, "Ann", ""), content)]).unwrap();
        assert!(shown.width <= 512 && shown.height <= 512);
    }
}
```

- [ ] **Step 2:** `cargo test --locked quote` — FAIL.
- [ ] **Step 3: Implement** `Placed::Voice`, `Placed::Card`, `Placed::Poll`.
- [ ] **Step 4:** `cargo test --locked` — PASS. Clippy clean.
- [ ] **Step 5: Commit** — "Paint voice messages, files and polls in a quote".

---

### Task 5: The handler says what the replied message holds

**Files:**
- Modify: `src/handlers/quote.rs`, `src/texts.rs`, `Cargo.toml` (`futures-util = { version = "0.3", default-features = false, features = ["std"] }` if `join_all` is used), `README.md`

**Interfaces:**
- Consumes: `quote::{Content, Image, Icon, clock, size}`.
- Produces (private):

```rust
struct Said {
    author_id: i64, name: String, user: Option<u64>, tag: Option<String>,
    content: Content,
    /// The Bot API file whose bytes belong in the content's image.
    picture: Option<String>,
}
/// What `message` holds, with its image still empty, and the file to fill it from.
fn content(message: &Message) -> (Content, Option<String>);
/// Bars for a voice message Telegram gives no waveform of: the same for the same `seed`.
fn made_up_waveform(seed: &str) -> Vec<u8>;   // 32 values of 0..=31
```
  and on `Content` in `src/quote/mod.rs`: `pub fn with_image(self, bytes: Arc<[u8]>) -> Self` (sets the bytes of the variant's image; other variants unchanged).

- The mapping, checked in this order (the first that fits):

| Message has | Content | File fetched |
|---|---|---|
| `photo`, `has_media_spoiler != Some(true)` | `Picture`, no badge, caption, label `QUOTED_PHOTO` | the first size at least 320 wide, else the last |
| `animation` | `Picture`, badge `"GIF"`, caption, label `QUOTED_ANIMATION` | its `thumbnail` |
| `video` | `Picture`, badge `"▶ " + clock(duration)`, caption, label `QUOTED_VIDEO` | its `thumbnail` |
| `video_note` | `Round`, badge `clock(duration)`, label `QUOTED_VIDEO_NOTE` | its `thumbnail` |
| `sticker` | `Sticker`, label as today (`"{emoji} Стікер"`) | the sticker itself if neither animated nor video, else its `thumbnail` |
| `voice` | `Voice { made_up_waveform(&file_unique_id), clock(duration) }` | — |
| `audio` | `Card { Audio, title or file_name or QUOTED_AUDIO, performer + " · " + clock(duration) }` (no performer: the clock alone) | — |
| `document` | `Card { File, file_name or QUOTED_DOCUMENT, size(file_size) or "" }` | — |
| `poll` | `Poll { question, option texts }` | — |
| `venue` | `Card { Place, venue.title, venue.address }` | — |
| `location` | `Card { Place, QUOTED_LOCATION, "" }` | — |
| `contact` | `Card { Contact, first + last name, phone_number }` | — |
| `dice` | `Text("{emoji} {value}")` | — |
| text or caption present | `Text` | — |
| anything else | `Card { Other, QUOTED_OTHER_KIND, "" }` | — |

  A spoilered photo, video or GIF, and any row whose file is missing (no thumbnail), is `Text` of the caption, or of the label when there is no caption. A message with a caption and a `Card`/`Voice` kind keeps the kind; the caption is dropped (as Telegram's own reply preview does). New texts: `QUOTED_LOCATION = "📍 Геопозиція"`, `QUOTED_OTHER_KIND = "Повідомлення"`. `QUOTED_OTHER` ("…") stays for neighbors' empty text until Task 6.

- `with_photos` (rename `with_looks`): besides photo and status per author, fetches each `picture` through the existing `file()` (same `PHOTO_TIMEOUT`) and applies `with_image`; a failed fetch leaves the image empty, which the renderer draws as the label. All fetches of one `/q` run concurrently (`futures_util::future::join_all`), authors' looks still fetched once per user.

- [ ] **Step 1: Write the failing tests** (handler tests, `parsed(...)` helper):

```rust
#[test]
fn a_photo_is_quoted_as_a_picture_of_fitting_size()
// photo sizes 90, 320, 1280 wide with file_ids "s","m","l", caption "море":
// content(..) == (Picture{image: Image{bytes: empty, label: "🖼 Фото"}, badge: None, caption: "море"}, Some("m"))
// sizes 90 and 160 only -> the 160 one.
#[test]
fn a_photo_under_a_spoiler_is_not_shown()
// has_media_spoiler true, no caption -> (Text("🖼 Фото"), None); with caption "тсс" -> (Text("тсс"), None)
#[test]
fn a_video_message_is_quoted_as_a_circle_with_its_length()
// video_note duration 7, thumbnail file_id "t" -> (Round{label "📹 Відеоповідомлення", badge Some("0:07")}, Some("t"))
#[test]
fn a_video_and_a_gif_carry_a_badge()          // "▶ 1:05" / "GIF"
#[test]
fn a_still_sticker_is_itself_and_a_moving_one_is_its_preview()
// static -> file_id; is_video with thumbnail "th" -> "th"; is_animated without thumbnail -> (Text("😀 Стікер"), None)
#[test]
fn a_voice_message_gets_bars_that_stay_the_same()
// made_up_waveform("a") == made_up_waveform("a") != made_up_waveform("b"); len 32; all <= 31
#[test]
fn audio_files_polls_places_and_contacts_are_cards()   // one assert_eq! per row of the table
#[test]
fn a_dice_is_its_emoji_and_value()            // "🎲 4"
```

and async handler tests against `serve(...)`:

```rust
#[tokio::test]
async fn the_picture_of_a_quoted_photo_is_fetched_and_the_sticker_sent()
// replies: getUserProfilePhotos NO_PHOTOS, getChat NO_STATUS, getFile for the photo, the file's bytes, SENT;
// the requests include a getFile whose body names the photo's file_id, and end with sendSticker.
#[tokio::test]
async fn a_picture_that_cannot_be_fetched_does_not_stop_the_sticker()
// getFile answers REFUSED -> sendSticker still sent, no QUOTE_FAILED message.
```

(The fake server answers in request order; with concurrent fetches make these tests independent of order — match requests by method/body rather than position, or have the test server reply by method. If `crate::testing::serve` cannot, add `serve_by_method` to `src/testing.rs`.)

- [ ] **Step 2:** `cargo test --locked quote` — FAIL.
- [ ] **Step 3: Implement** `content`, `made_up_waveform` (FNV-1a as `id_of_name`, stepped per bar), `Content::with_image`, the fetching. Update the existing `Said` tests to the new field.
- [ ] **Step 4: README.** Replace "Quotes show plain text: formatting, pictures and custom emoji inside the quoted messages are left out." with a sentence saying photos, video messages, stickers, voice messages, files and polls are painted as still pictures (a video as its preview frame), and that formatting and custom emoji inside text are left out.
- [ ] **Step 5:** `cargo test --locked` — PASS. Clippy and `cargo fmt --check` clean.
- [ ] **Step 6: Commit** — "Quote a message as what it holds, not as a label".

---

### Task 6: Neighbors bring their media too

**Files:**
- Modify: `src/members.rs`, `src/handlers/quote.rs`

**Interfaces:**
- Consumes: `quote::{Content, Image, Icon, clock, size}`, `texts::QUOTED_*`.
- Produces: `Fetched.text: String` is replaced by `pub content: Content`, with the image bytes already downloaded. `neighbors` in the handler copies it into `Said { content, picture: None }`.
- The mapping mirrors Task 5's table, from `grammers_client::media::Media` (`message.media()`): `Photo`; `Document` told apart by its raw attributes (`tl::enums::DocumentAttribute::Video` with `round_message` → `Round`; `Animated` → GIF; `Video` → video; `Audio` with `voice` → `Voice` with the real `waveform` unpacked from 5-bit values; `Audio` → audio card; else file card); `Sticker` (its document's bytes when the mime type is `image/webp`, else its thumbnail); `Poll`; `Venue`; `Geo`/`GeoLive`; `Contact`; `Dice`. Anything else with text is `Text`; with none, `Card { Other, QUOTED_OTHER_KIND, "" }`. A spoilered photo or video (raw `MessageMediaPhoto.spoiler` / `MessageMediaDocument.spoiler`) is `Text`, as in Task 5.
- Downloading: the smallest downloadable thumb at least 320 wide (else the largest) through `Client::iter_download` (`grammers-client-0.12.0/src/client/files.rs:162`, sizes in `src/media/photo_sizes.rs`), collected into memory, each under a timeout of 10 s, all messages concurrently. Stripped/inline thumbs (`PhotoStrippedSize`, `PhotoPathSize`) are skipped. A failed download leaves the image empty.
- Pure helpers get unit tests; the network part does not (no MTProto fake exists in the repo).

- [ ] **Step 1: Write the failing tests** in `src/members.rs`:

```rust
#[test]
fn a_waveform_is_unpacked_from_five_bits_a_bar() {
    // 0b11111_000, 0b00_11111_0, ... : bars 31, 0, 31, 0
    assert_eq!(unpacked(&[0b0001_1111, 0b0111_1100]), [31, 0, 31]);
    assert_eq!(unpacked(&[]), [] as [u8; 0]);
}
```
  (Telegram packs bars little-endian: bar `i` is bits `5i..5i+5` of the byte stream read as a little-endian bit string; the number of bars is `len * 8 / 5`.)

  and, for the choice of thumb, `fn fitting(widths: &[i32]) -> Option<usize>` — index of the first width ≥ 320, else of the largest, `None` when empty: `fitting(&[90, 320, 1280]) == Some(1)`, `fitting(&[90, 160]) == Some(1)`, `fitting(&[]) == None`. Use `fitting` in the handler's photo choice from Task 5 too (move it to `src/quote/mod.rs` as `pub fn fitting`).

- [ ] **Step 2:** `cargo test --locked members` — FAIL.
- [ ] **Step 3: Implement** `unpacked`, `fitting`, the mapping and the downloads; update `neighbors`.
- [ ] **Step 4:** `cargo test --locked` — PASS. Clippy, fmt clean. `cargo build --release --locked` succeeds.
- [ ] **Step 5: Try it for real.** Run the bot with the developer's `.env` in a supergroup: `/q` on a photo, a video message, a sticker, a voice message, a file, a poll; `/q 3 2` over mixed messages; `/q -4 1 3`. Each answers with a sticker that shows the media. Report what was and was not tried.
- [ ] **Step 6: Commit** — "Paint the media of neighboring messages in a quote".
