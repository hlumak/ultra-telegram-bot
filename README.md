# Ultra Potuzhniy Bot 🤖

<img src="assets/avatar.png" alt="Bot avatar" width="160" align="right">

A fast multitool Telegram bot for group chats, written in Rust. It tags everyone,
turns TikTok, Instagram and Pinterest links into videos and photos, converts the
money people mention, and removes reply keyboards other bots leave behind.

This is a rewrite of the original Node.js bot; the old code is in the git history.

## Features ✨

- **Tag all members** with one command, with a custom tag message: text, photo,
  video, GIF, sticker, audio, voice, video note or document
- **Media downloads**: paste a link and the bot answers with the video or photos
  - TikTok videos and photo posts
  - Instagram reels and videos (photo posts need a login, see below)
  - Pinterest pins, including `pin.it` short links
- **Currency conversion**: write "50 баксов", "100€", "2к грн" or "0.1 btc" and
  the bot answers with the amount in hryvnias, dollars, euros, pounds and zlotys
  - Reads UAH, USD, EUR, GBP, PLN, BTC, ETH and TON, by sign, code or name
  - Understands "1 000,50", "1,000.50", "2к" and "1.5 млн"
  - Each answer has a red 🗑 button that removes it, for anyone in the chat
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

Links pasted into a chat are picked up without `/dl`, and amounts of money are
converted, when the bot can see ordinary messages: make it an admin, or turn off
privacy mode in @BotFather.

Exchange rates come from Coinbase's public API, which needs no key. They are
fetched when the first amount shows up and refreshed at most once an hour; if
Coinbase does not answer, the last rates serve for up to 12 hours, and after
that the bot says nothing rather than guess.

## Setup 🛠️

You need [Rust](https://rustup.rs) and Python 3.10 or newer. Without Python the
bot still runs, but there are no photo downloads and videos take longer to start.

```sh
cp .env.example .env    # then fill in BOT_TOKEN
cargo build --release
./target/release/ultra-potuzhniy-bot
```

On first start the bot downloads its own `yt-dlp`, `gallery-dl` and `ffmpeg` into
`libs/` (the first two into a Python environment of their own) and keeps them
updated daily. Nothing is installed system-wide.

### Settings (`.env`)

| Variable | Required | Purpose |
|---|---|---|
| `BOT_TOKEN` | yes | Token from @BotFather |
| `API_ID`, `API_HASH` | for tagging | From [my.telegram.org](https://my.telegram.org); needed to list group members |
| `DATA_DIR` | no | Where the database and sessions live (default `data`) |
| `LIBS_DIR` | no | Where the download tools live (default `libs`) |
| `MAX_DOWNLOADS` | no | How many downloads run at once (default: one per CPU core, at most 3) |
| `COOKIES_FILE` | no | A `cookies.txt` of a logged-in browser session; Instagram photo posts need one |
| `THIRD_PARTY_FALLBACK` | no | Set to `1` to fetch TikTok posts blocked in the bot's region through tikwm.com, which then sees the links |
| `BOT_API_URL` | no | Address of a self-hosted Bot API server to use instead of Telegram's |

`.env`, `data/` and `libs/` are git-ignored: the token never goes into the repository.

## Small servers

The bot itself needs little: about 9 MB of memory and a single thread while it
waits for messages. What a server feels is the downloads. Each one runs `yt-dlp`
for a couple of seconds, which takes about 70 MB of memory and keeps a CPU core
busy, so the bot runs only as many at once as the machine has cores; the rest
wait their turn. Set `MAX_DOWNLOADS=1` if memory is tight.

To see what the bot costs on a given machine (Linux only, nothing touches Telegram):

```sh
python3 bench/bench.py target/release/ultra-potuzhniy-bot
```

## Development

```sh
cargo test
cargo clippy --all-targets
```

Set `RUST_LOG=info,ultra_potuzhniy_bot=debug` to see each handled message in the log.

## License

GPL-3.0, see [LICENSE](LICENSE).
