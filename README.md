# Ultra Potuzhniy Bot 🤖

<img src="assets/avatar.png" alt="Bot avatar" width="160" align="right">

A fast multitool Telegram bot for group chats, written in Rust. It tags everyone,
turns TikTok, Instagram and Pinterest links into videos and photos, and removes
reply keyboards other bots leave behind.

This is a rewrite of the original Node.js bot; the old code is in the git history.

## Features ✨

- **Tag all members** with one command, with a custom tag message: text, photo,
  video, GIF, sticker, audio, voice, video note or document
- **Media downloads**: paste a link and the bot answers with the video or photos
  - TikTok videos and photo posts
  - Instagram reels and videos (photo posts need a login, see below)
  - Pinterest pins, including `pin.it` short links
- **Keyboard removal**: clears a reply keyboard stuck in the chat
- Works in groups, supergroups and forum topics

## Commands 📋

| Command | What it does |
|---|---|
| `/tag_all` | Tag everyone, with the saved tag message |
| `/tag_all_without_msg` | Tag everyone, without the tag message |
| `/set_tag_msg` | Set the tag message (reply to a message, or send it to the bot privately) |
| `/dl <link>` | Download the video or photos behind a link |
| `/rmkb` | Remove a reply keyboard left by another bot |
| `/about` | About the bot |

Links pasted into a chat are picked up without `/dl` when the bot can see ordinary
messages: make it an admin, or turn off privacy mode in @BotFather.

## Setup 🛠️

You need [Rust](https://rustup.rs) and, for photo downloads, Python 3.

```sh
cp .env.example .env    # then fill in BOT_TOKEN
cargo build --release
./target/release/ultra-potuzhniy-bot
```

On first start the bot downloads its own `yt-dlp`, `ffmpeg` and `gallery-dl` into
`libs/` and keeps them updated daily. Nothing is installed system-wide.

### Settings (`.env`)

| Variable | Required | Purpose |
|---|---|---|
| `BOT_TOKEN` | yes | Token from @BotFather |
| `API_ID`, `API_HASH` | for tagging | From [my.telegram.org](https://my.telegram.org); needed to list group members |
| `DATA_DIR` | no | Where the database and sessions live (default `data`) |
| `LIBS_DIR` | no | Where the download tools live (default `libs`) |
| `COOKIES_FILE` | no | A `cookies.txt` of a logged-in browser session; Instagram photo posts need one |
| `THIRD_PARTY_FALLBACK` | no | Set to `1` to fetch TikTok posts blocked in the bot's region through tikwm.com, which then sees the links |

`.env`, `data/` and `libs/` are git-ignored: the token never goes into the repository.

## Development

```sh
cargo test
cargo clippy --all-targets
```

Set `RUST_LOG=info,ultra_potuzhniy_bot=debug` to see each handled message in the log.

## License

GPL-3.0, see [LICENSE](LICENSE).
