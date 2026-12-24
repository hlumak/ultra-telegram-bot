# Ultra Potuzhniy Bot 🤖

<img src="assets/avatar.png" alt="Bot avatar" width="160" align="right">

A fast multitool Telegram bot for group chats, written in Rust. It tags everyone,
turns TikTok, Instagram and Pinterest links into videos and photos, finds songs
by name and sends them as audio, converts the money people mention, makes quote stickers out of messages, plays UNO and games of chance,
and removes reply keyboards other bots leave behind.

This is a rewrite of the original Node.js bot; the old code is in the git history.

## Features ✨

- **Tag all members** with one command, with a custom tag message: text, photo,
  video, GIF, sticker, audio, voice, video note or document
- **Media downloads**: paste a link and the bot answers with the video or photos
  - TikTok videos and photo posts
  - Instagram reels and videos (photo posts need a login, see below)
  - Pinterest pins, including `pin.it` short links
- **Music**: `/music lady gaga the dead dance` answers with a list of songs, and
  the one picked arrives as audio with its artist, title and cover
  - Searches the catalog of YouTube Music, so the list is album tracks rather
    than video clips and re-uploads
  - A song YouTube does not give comes from SoundCloud, when it has the same
    song in full
  - A song sent once is sent again at once, from Telegram's own copy
- **Currency conversion**: write "50 баксов", "100€", "2к грн" or "0.1 btc" and
  the bot answers with the amount in hryvnias, dollars, euros, pounds and zlotys
  - Reads UAH, USD, EUR, GBP, PLN, BTC, ETH and TON, by sign, code or name
  - Understands "1 000,50", "1,000.50", "2к" and "1.5 млн"
  - Each answer has a red 🗑 button that removes it, for anyone in the chat
- **Quote stickers**: answer a message with `/q` and the bot draws it as a sticker,
  with the author's photo and name
  - `/q 3` takes the two messages after it as well, `/q -3` the two before it
  - `/q 3 2` takes three and leaves the second out: any numbers after the first
    are positions to skip, counted from the top
  - The name is followed by the author's emoji status and by their tag in the group
  - `/qs` saves a sticker to the group's own sticker pack, `/qd` removes it
- **UNO**: `/uno` gathers a table for 2 to 10 members of the group, and the
  game opens in Telegram itself, as a Mini App
  - The official rules, with 7 cards each, a minute for a turn, and "УНО!" that
    others can catch you without
  - Whoever starts the game chooses whether +2 and +4 may be passed on to the next
    player, and whether to play to the first without cards or to the last with them
  - The table has a chat of its own, with quick words, and the history of all moves
  - The message in the group shows who sits at the table and who won
  - Off unless `UNO_APP` is set
- **Games of chance**, typed as ordinary messages (Russian spellings work too)
  - `!інфа завтра буде сніг`: how likely it is, in percent
  - `!хто з'їв торт`: picks a member of the chat
  - `!сватаємо`, `!шиперимо`: picks two members
  - `!відповідь йти на пари?`: yes or no
- **Трохим**, a character who talks in the group: call him by name ("Трохиме, шо
  думаєш?"), answer one of his answers or mention the bot, and he says what he thinks
  - Sharp-tongued, swears, helps when asked and loses patience with silly questions
  - Follows the conversation: he sees the last 60 messages of the chat, and
    searches the older ones when asked about them
  - Looks at photos, videos and stickers, the moving ones too, and hears voice
    messages if `STT_API_KEY` is set
  - Searches the web when asked to, or when he cannot answer without it
  - Off unless `LLM_API_KEY` is set
- **Keyboard removal**: clears a reply keyboard stuck in the chat
- Works in groups, supergroups and forum topics

## Commands 📋

| Command | What it does |
|---|---|
| `/tag_all` | Tag everyone, with the saved tag message |
| `/tag_all_without_msg` | Tag everyone, without the tag message |
| `/set_tag_msg` | Set the tag message (reply to a message, or send it to the bot privately) |
| `/dl <link>` | Download the video or photos behind a link |
| `/music <name>` | Find a song by name and send it as audio |
| `/q [n] [skip…]` | Make a quote sticker of the message replied to; `n` adds its neighbors (up to 10), the numbers after it leave messages out |
| `/qs [emoji]` | Save the quote sticker replied to into the group's sticker pack |
| `/qd` | Remove the sticker replied to from the group's sticker pack |
| `/uno` | Gather a table for a game of UNO |
| `/leave_join_random` | Step out of the games of chance, or back in |
| `/rmkb` | Remove a reply keyboard left by another bot |
| `/about` | About the bot |

Links pasted into a chat are picked up without `/dl`, and amounts of money are
converted, when the bot can see ordinary messages: make it an admin, or turn off
privacy mode in @BotFather.

The games are picked up the same way. `!хто` and `!сватаємо` choose among the
group's members, so like `/tag_all` they need `API_ID` and `API_HASH`; so does
`/q` with a number, and that one works in supergroups only, because the Bot API
cannot fetch a message by its id.

The group's sticker pack is created by the first `/qs`. Telegram wants every pack
to belong to a person, so it belongs to whoever sent that first `/qs`; the bot
keeps adding to it on their behalf. A quote paints what a message holds: a photo, a video message in
its circle, a sticker, a voice message, a file, a poll. The sticker is a still
picture, so a video or a GIF is shown as its preview frame, and a photo sent
under a spoiler stays hidden. Formatting and custom emoji inside text are left out.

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
| `API_ID`, `API_HASH` | for tagging, `!хто`, `/q 3` | From [my.telegram.org](https://my.telegram.org); needed to list group members and to read messages by id |
| `ADMIN_ID` | no | Your numeric Telegram id: the bot then serves only the groups and people you approve (see below). Without it the bot is open to everyone |
| `DATA_DIR` | no | Where the database and sessions live (default `data`) |
| `LIBS_DIR` | no | Where the download tools live (default `libs`) |
| `MAX_DOWNLOADS` | no | How many downloads run at once (default: one per CPU core, at most 3) |
| `COOKIES_FILE` | no | A `cookies.txt` of a logged-in browser session; Instagram photo posts need one, and so may `/music` on a server |
| `THIRD_PARTY_FALLBACK` | no | Set to `1` to fetch TikTok posts blocked in the bot's region through tikwm.com, which then sees the links |
| `MUSIC_PROXY` | no | A proxy to fetch songs through, such as `socks5://127.0.0.1:1080`; see "Music on a server" |
| `LLM_API_KEY` | for Трохим | An Anthropic API key; see "Трохим" |
| `LLM_MODEL` | no | The model that speaks for Трохим (default `claude-haiku-5-5`) |
| `LLM_API_URL` | no | Address of the model's API, if not Anthropic's own |
| `STT_API_KEY` | for voice | A [Groq](https://console.groq.com/keys) key: with it Трохим hears voice messages |
| `STT_MODEL` | no | The model that recognizes speech (default `whisper-large-v3`) |
| `STT_API_URL` | no | Address of another service with the same API as Groq's or OpenAI's |
| `BOT_API_URL` | no | Address of a self-hosted Bot API server to use instead of Telegram's |
| `UNO_APP` | for UNO | The short name of the Mini App from @BotFather; see "UNO" |
| `UNO_SECRET` | for UNO | What the bot and the game's server know each other by, 32 characters or more |
| `UNO_BOT_ADDR`, `UNO_WEB_ADDR` | no | Where the two listen (default `127.0.0.1:7201` and `127.0.0.1:7200`); only addresses of the machine itself |
| `UNO_DATA_DIR` | no | Where the game's server keeps the games (default `data/uno`) |

`.env`, `data/` and `libs/` are git-ignored: the token never goes into the repository.

## Трохим

Set `LLM_API_KEY` to a key from
[platform.claude.com](https://platform.claude.com) and the groups the bot serves
get Трохим. He answers a message that has his name in it in any form (Трохим,
Трохиме, Трохима) or misspelt as Трахим, Трохім or Трохым, a reply to one of his
own answers, or a mention of the bot's @username; he never speaks first and stays
out of private chats. A name added by an edit calls him too, as long as he
remembers the message; a correction of what he has answered does not. An admin
who writes as the group is heard like anyone else. A reply that is nothing but
laughter gets a reaction from him and no answer, which costs nothing. To hear
the messages he needs what the links and the money need: admin rights in the
group, or privacy mode turned off.

Every answer is a request to Anthropic's API, paid from the key's account. To
keep that in hand he gives one answer at a time per group: people who call him
while he is answering wait for their turn, four of them at most, and are
answered in the order they called. He answers the same person at most once in
five seconds; a call before that is dropped. A group gets at most 100 answers an
hour, failed ones not counted: when they run out he says once that he is off for
a while. When an answer fails he says so instead of going silent. All the groups
together get at most 200, failed ones included. What each request cost, in
tokens, is in the log. His instructions, the same in every request, are cached
by the API for five minutes, so a lively conversation pays for them in full only
once.

He looks at the photo, the video, the round video, the GIF, the sticker or the
picture or video sent as a file in the message he answers and in the one it
replies to, and at no others: to show him something, call him in a reply to it.
The model takes no video, so the bot cuts up to four frames out of it with its
own `ffmpeg`. Of a video over 20 MB, which the Bot API does not hand to bots, or
larger than 2560 by 1440, which takes too much memory, he sees only the small
preview. A sticker that moves he sees in up to six small pictures: a video one is
cut by `ffmpeg`, and a drawn one (`.tgs`) the bot draws itself. One it cannot
draw, about one in twenty, he sees by its preview. An answer about a picture
costs about twice as much as one without.

The model takes no sound either. With `STT_API_KEY` set, a voice or a round
video message is turned into text by Groq when it replies to one of his answers,
or when somebody calls him in a reply to it; the rest are never sent there. Of a
round video Groq gets the sound alone, without the picture. He listens to three
minutes at most. Without the key he hears nothing and says so when asked.

He remembers the last 60 messages of each group, up to 500 characters of each
and 120 of the message it replies to, and his own last ten answers, so as not to
repeat them. The message he answers he reads whole, with the one it replies to.
Those messages, with the names of their authors (a person's first name, the
title of an admin or of a channel), and the pictures named above are what goes
to Anthropic. The model is told who Трохим is and what the chat said, and
nothing about the bot, its owner or its server, so there is nothing he can be
talked into giving away. What he says goes out as plain text, and a username in
it tags nobody.

What he hears is also written down in the bot's database (`bot.db` in
`DATA_DIR`): the text of the messages of the groups he is in and the names of
their authors, no pictures or sound. After a restart he goes on from there, and
when he is asked about something he no longer has in mind ("what did I ask you
to call me?") the model searches it by words and gets up to 30 messages that
hold them. The file stays small: 20 000 messages of a group are kept at most, a
few megabytes. Once a day those over a month old are condensed, which leaves out
stickers, laughter and what a message replied to and cuts the rest to 200
characters, and those over a year old are deleted. All that is kept of a group
is deleted when the bot leaves it. Telegram does not tell bots about deleted
messages, so one deleted in the chat stays until its time comes.

The model can also read the chat from a date on ("what did we talk about a year
ago"): up to 80 messages, 400 characters of each. What is from before the bot
began to write down comes from Telegram, in a supergroup and with `API_ID` and
`API_HASH` set; it is sent to the model and not stored. He looks back at most
three times for one answer, and each time costs one more request to the model.

He searches the web only when somebody asks him to, or asks about a fact he does
not know or that may have changed. Anthropic's API does the search, twice at most
for one answer, and he names the sites he took the answer from, with links to the
pages. The search gets a query the model words; it is told to leave out the
people of the chat and what they said of themselves. A search costs a cent, and
reading what it found about two more, ten times as much as a usual answer.

With `API_ID` and `API_HASH` set he is also told who is in the group, bots among
them (the first hundred names and usernames, asked of Telegram once an hour),
and these go to Anthropic too.

## UNO

The game is a second program, `ultra-uno`, which runs next to the bot. It serves
the page people play on and keeps the tables; the bot tells it who is who. The
two talk over the loopback only, and `ultra-uno` has neither the bot's token nor
its database.

```
Telegram ── bot ◄── 127.0.0.1:7201 ── ultra-uno ◄── 127.0.0.1:7200 ── HTTPS proxy ◄── the page
```

`/uno` posts a message with a button. Whoever opens it takes a seat, the one who
wrote the command chooses the rules and starts the game. People who come later
watch, or sit down while nobody has finished yet. Only members of the group get
in: the page sends what Telegram signed about the person, and the bot checks the
signature and the membership. A game survives a restart of either program, and
everyone sees only their own cards.

**To try it without Telegram**, start a stand-in for the bot and the server with
the same secret, and open one of the printed links per browser tab:

```sh
export UNO_SECRET=0123456789abcdef0123456789abcdef
cargo run -p uno --example dev_bot -- Оля Макс Іра    # in one terminal
cargo run -p uno                                      # in another
```

**To have it in Telegram** the page needs an address with HTTPS. Then:

1. In @BotFather, `/newapp`: pick the bot, give a title, a description and a
   640×360 picture, the address of the page, and a short name such as `uno`.
2. In the bot's `.env`: that short name as `UNO_APP`, and `UNO_SECRET` from
   `openssl rand -hex 32`. `ultra-uno` gets the same secret.
3. Restart the bot. `/uno` appears in its menu.

[Tailscale Funnel](https://tailscale.com/kb/1223/funnel) gives such an address
for free and hides that of the server; "UNO on a server" below has the commands.
A domain behind Cloudflare, or any proxy that passes WebSockets and the `Host`
header on, works too.

## Who may use the bot

Out of the box anyone can add the bot to a group or write to it. Set `ADMIN_ID`
to your numeric Telegram id (ask [@userinfobot](https://t.me/userinfobot)) and
press Start in the bot, and it becomes yours to hand out:

- A group it is added to, or a person who writes to it, gets no answer until
  you allow them. The bot sends you a private message with two buttons, allow
  or deny; denying a group makes the bot leave it.
- `/admin` in your private chat with the bot opens a menu: the requests still
  waiting, the allowed groups, the allowed people, the denied, and how the bot
  itself is doing. Every chat has a page with what the bot keeps for it and
  the buttons to allow it, deny it or take it off the list. A group taken off
  is left, and the bot asks before doing that; a person taken off may ask
  again, a person denied may not. `/admin` shows in the `/` menu of that chat
  only.
- In an allowed group every member can use the bot.
- Groups the bot already served before `ADMIN_ID` was set stay allowed.

## Music on a server

Songs are found in the catalog of YouTube Music and fetched from YouTube with
`yt-dlp`. From a home connection that works as it is. From a hosting provider's
address YouTube usually answers "Sign in to confirm you're not a bot": the
search still works, but the songs do not come.

The bot then looks for the song on SoundCloud, which needs no setup. Anyone
uploads there, so it takes only a track that names the song and its artist, runs
as long to within 7 seconds and does not call itself a remix, a cover or another
version; the message says that the song came from SoundCloud. What labels upload
themselves is encrypted or cut to 30 seconds, and is passed over. Of 24 songs
tried in December 2026, 15 were found: nearly all the Ukrainian and Russian ones,
but few of the big Western hits. When there is nothing, the bot says so.

There are two ways to get the songs from YouTube itself:

- `MUSIC_PROXY`: an address YouTube does not turn away, in the form
  `yt-dlp --proxy` takes. Only the songs from YouTube go through it.
- `COOKIES_FILE`: the `cookies.txt` of a logged-in YouTube session. Use a spare
  account: YouTube may restrict one that a tool uses, and the cookies expire.
  Export it from a private window that is closed right after, or the browser
  goes on using the session and the file stops working early. The bot must be
  able to write to the file, since `yt-dlp` keeps it current. With a cookies
  file the bot also installs [Deno](https://deno.com) into `libs/` (about
  100 MB): YouTube gives a logged-in session puzzles that take a JavaScript
  runtime to solve, and a song then takes about 350 MB of memory for a few
  seconds.

The file is the audio the site already has (AAC, about 130 kbit/s on YouTube and
96 to 160 on SoundCloud) put into an M4A as it is, so nothing is encoded on the
server.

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

## Running on a server

The bot runs as a systemd service under a user of its own, from
`/opt/ultra-telegram-bot`. The unit, [`deploy/ultra-potuzhniy-bot.service`](deploy/ultra-potuzhniy-bot.service),
gives it a low CPU and disk weight and caps its memory at 512 MB, so whatever
else runs on the machine comes first, and lets it write only to `data/` and `libs/`.

First install, as root on a Linux server with Python 3.10 or newer
(on Debian and Ubuntu, `apt install python3-venv`):

```sh
useradd --system --home-dir /opt/ultra-telegram-bot/data --no-create-home --shell /usr/sbin/nologin tgbot
install -d -m 755 /opt/ultra-telegram-bot
install -d -o tgbot -g tgbot -m 700 /opt/ultra-telegram-bot/data /opt/ultra-telegram-bot/libs
# .env: BOT_TOKEN, API_ID, API_HASH, and on a small server MAX_DOWNLOADS=1
install -o root -g tgbot -m 640 .env /opt/ultra-telegram-bot/.env
install -m 755 ultra-potuzhniy-bot /opt/ultra-telegram-bot/
install -m 700 deploy/deploy.sh /opt/ultra-telegram-bot/deploy.sh
cp deploy/ultra-potuzhniy-bot.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable --now ultra-potuzhniy-bot
journalctl -u ultra-potuzhniy-bot -f
```

On the first start it installs its download tools into `libs/` (about 180 MB, a
few seconds). Build the binary on another machine rather than on a small
server: a release build keeps every core busy for minutes. The one CI builds on
`ubuntu-24.04` needs glibc 2.39 or newer.

### UNO on a server

`ultra-uno` runs under a user of its own, from `/opt/ultra-uno`. Its unit,
[`deploy/ultra-uno.service`](deploy/ultra-uno.service), caps it at 64 MB, lets it
write only the games and reach only the machine itself. Once, as root, with
`deploy.sh`, the unit and a `.env` copied over from `deploy/` and your machine:

```sh
# The deploy script has to know of the second program before the first such deploy
install -m 700 deploy.sh /opt/ultra-telegram-bot/deploy.sh
useradd --system --home-dir /opt/ultra-uno --no-create-home --shell /usr/sbin/nologin ultra-uno
install -d -m 755 /opt/ultra-uno
install -d -o ultra-uno -g ultra-uno -m 700 /opt/ultra-uno/data
# .env: UNO_SECRET, the same as in the bot's
install -o root -g ultra-uno -m 640 .env /opt/ultra-uno/.env
cp ultra-uno.service /etc/systemd/system/
systemctl daemon-reload && systemctl enable ultra-uno
```

The next automatic deploy brings the program and starts it. If there is nothing
to push, re-run the last Deploy in the Actions tab; or put the program at
`/opt/ultra-uno/ultra-uno` by hand and `systemctl start ultra-uno`. To switch the
game off, `systemctl disable --now ultra-uno`: deploys then leave it alone. Then
the address:

```sh
curl -fsSL https://tailscale.com/install.sh | sh
tailscale up --hostname=uno --accept-dns=false   # opens a link to sign in
tailscale funnel --bg 7200                       # prints the address; stays on after a reboot
```

The name of the machine and of the tailnet become public with the certificate,
so pick ones that say nothing. `tailscale funnel status` shows the address, and
`tailscale funnel reset` takes it down.

### Automatic deploys

`.github/workflows/ci.yaml` checks every push and pull request (format, Clippy,
tests). On `main` it also builds the two release binaries, and
`.github/workflows/deploy.yaml` then sends them to the server, where
[`deploy/deploy.sh`](deploy/deploy.sh) puts them live: it checks them against
their sha256, keeps the previous ones and restarts the program that changed. It
waits up to a minute for the bot to log `running as @…` and for `ultra-uno` to
answer at `/health`. If either does not happen, the previous binaries go back and
the deploy fails. `ultra-uno` is left out while its service is not installed or is
disabled. Logs
are in `/var/log/ultra-telegram-bot-deploy/`; the live commit is in
`/opt/ultra-telegram-bot/REVISION`.

- A commit message containing `[skip deploy]` is left out; the next push takes it along.
- To go back to an older build, re-run its Deploy run in the Actions tab
  (CI keeps the binaries for 30 days).
- Deploys replace only the binaries. A change to a unit or to `deploy.sh` is
  copied to the server by hand. A `deploy.sh` from before the game refuses the
  two binaries and changes nothing, so copy the new one first.

The workflow connects with a key that may run only the script. On the server, in
`/root/.ssh/authorized_keys`:

```
restrict,command="/opt/ultra-telegram-bot/deploy.sh" ssh-ed25519 AAAA… github-actions-deploy@ultra-telegram-bot
```

`restrict` turns off the shell, port forwarding and the rest; the forced command
gets what the client asked to run as `SSH_ORIGINAL_COMMAND`, and accepts only a
full commit sha and the sha256 of the build, with the build on stdin. The GitHub
environment `production` holds three secrets: `DEPLOY_HOST` (the server's
address), `DEPLOY_KNOWN_HOSTS` (its line `<address> ssh-ed25519 …`) and
`DEPLOY_SSH_KEY` (the private key). The address stays out of this repository.
To replace the key, swap the public half on the server and the secret.

## Development

The repository is a Cargo workspace: the bot at the root, the game's server and
its page in `uno/`, and what the two say to each other in `uno-link/`.

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
# The deploy script, on a pretend server
docker run --rm -v "$PWD/deploy:/deploy:ro" debian:trixie-slim bash /deploy/test.sh
```

Set `RUST_LOG=info,ultra_potuzhniy_bot=debug` to see each handled message in the log.

## Credits

Quote stickers are drawn with fonts that ship inside the program, see
[assets/fonts](assets/fonts/README.md): Noto Sans (SIL Open Font License 1.1) and
Twemoji Mozilla (emoji graphics © Twitter, Inc and other contributors, CC BY 4.0).
The UNO page uses [Unbounded](uno/page/unbounded-OFL.txt) (SIL Open Font License 1.1);
its cards are drawn for this project. UNO is a trademark of Mattel, which has
nothing to do with this bot.

## License

GPL-3.0, see [LICENSE](LICENSE).
