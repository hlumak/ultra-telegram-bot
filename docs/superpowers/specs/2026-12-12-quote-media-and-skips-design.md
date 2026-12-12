# Quote stickers: leave messages out, and paint what a message holds

## Intent

A quote sticker should look like the piece of chat it came from. Today `/q n`
takes every message of a run, and a message without words is drawn as a label
("📹 Відеоповідомлення"). Two changes:

1. `/q` can leave some messages of the run out.
2. The sticker shows what each message holds: the photo, the round video, the
   sticker, the voice message, and so on.

## Goals

- `/q 3 2`: three messages, without the 2nd. `/q 5 2 4` keeps the 1st, 3rd, 5th.
- Every kind of message is painted as itself, both the message replied to and
  the neighbors a span brings in.
- A sticker always comes: when a picture cannot be had, the label of today
  stands in for it.

## Non-goals

- Moving stickers. The sticker stays a still picture; a video, a GIF and a
  video message are painted as their preview frame.
- Formatting inside text (bold, italics, links) and custom emoji. They stay
  plain, as now.

## Anti-goals

- `/q` becoming slow or failing because one picture did not download.
- The old forms (`/q`, `/q 3`, `/q -3`) changing their meaning.
- Heavy work on the server: no video decoding, no new native dependencies.

## Constraints

- The VPS gives the bot little processor time; drawing already runs off the
  main thread and must stay light.
- Only JPEG (`zune-jpeg`) and WebP (`image-webp`) are decoded today. Telegram's
  previews come as JPEG or WebP, which covers what is needed. Animated (TGS) and
  video (WebM) stickers are painted from their thumbnail.
- The Bot API gives the replied message whole. Neighbors come over the second
  connection (`Members::messages`, grammers) and today carry text only; their
  media has to be read and downloaded there. Works in supergroups only, as now.
- A sticker is at most 512 px on its longer side.

## Approaches

**Writing the skip**

1. *Span, then positions to leave out* (`/q 3 2`). Digits and spaces only; the
   old forms keep working unchanged. **Chosen.**
2. *List of positions to keep* (`/q 1 3`). Reads naturally, but a lone number
   would still mean a span, so the same number means two things.

**Painting media**

1. *Still picture from Telegram's preview frames.* No new dependencies, cheap.
   **Chosen.**
2. *Video sticker (WebM) that moves.* Needs ffmpeg and VP9 encoding on a server
   that has no processor time to spare. Rejected.

## Design

### The command

- The first number is the span, as now: `3` is the message replied to and two
  after it, `-3` the two before it. At most 10 either way.
- Every number after it is a position to leave out, counted from 1, top to
  bottom as the messages stand in the chat (so for `/q -3 1` the 1st is the
  oldest of the three).
- Positions outside the span, zero, negatives and words are ignored.
- Positions count the ids of the span, so a deleted message still holds its
  position.
- If everything is left out, the bot answers with the usage text.
- The usage text, `/start` help and the README describe the new form.

### What each kind of message looks like

| Message | Drawn as |
|---|---|
| Text | as now |
| Photo | the picture in the bubble, corners rounded, caption under it |
| Video, GIF | the preview frame like a photo, with a play mark and the duration ("GIF" for a GIF); caption under it |
| Video message | the preview frame in a circle, no bubble behind it |
| Sticker | the sticker itself, no bubble; animated and video ones from their thumbnail |
| Voice | a play button, a drawn waveform, the duration |
| Audio | a note icon, the title and the performer (or the file name), the duration |
| File | a file icon, the name and the size |
| Poll | the question and its options, each with an empty circle |
| Location, venue, contact, dice, anything else | an icon and a short line (place name, contact name, the dice emoji and value) |

- The name of the author (with status and tag) stands above the content as
  now. For the kinds without a bubble (video message, sticker) the name gets a
  small bubble of its own above the picture when the message leads its group.
- A picture is as wide as the text line at most and keeps its proportions; a
  very tall one is cropped to a sensible height from the middle.
- When the picture of a message cannot be fetched or read in time, the message
  is drawn with the label used today.

### Shape of the code

- `quote::Quote` grows from `{ author, text }` to an author plus a content enum
  (text; picture with optional badge and caption; round picture; sticker
  picture; voice; a line with an icon and two texts; poll). The renderer lays
  out and draws each variant; it stays free of Telegram types and of the
  network.
- `handlers/quote.rs` turns a Bot API `Message` into that content and fetches
  the files (reusing `file`, with the same timeout). Pictures of the messages
  are fetched concurrently.
- `Members::messages` returns, next to the text, what the message holds and
  the bytes of its preview where it has one.
- The parsing of the command (`span`, the positions) stays in pure functions
  with tests of their own.

## Left to the builder

- Exact sizes, the icons (drawn as paths, not font glyphs, unless the emoji
  font serves), the waveform's look when Telegram gives none.
- Which photo size to download (the smallest that is at least as wide as the
  bubble at sticker scale).
- How the grammers side downloads a preview.
- Tests in the style of the existing ones: the renderer by pixels, the handler
  against the fake Bot API in `testing.rs`.
