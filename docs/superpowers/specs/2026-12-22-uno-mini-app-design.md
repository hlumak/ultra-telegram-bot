# UNO: a Mini App next to the bot

Date: 2026-12-22. Status: approved by the owner.

What the owner said: "Implement mini app in this bot, uno game", then "Make it
like monorepo web server near the bot, maybe it could connect to each other
locally?". Everything else here is the builder's proposal.

Changed the same day, after the first games in a real group. The players asked
to pass a Draw Two on, to play on after the first winner, for a seat for those
who come late, for messages about the moves that one notices, and what the
marks on the cards are for. They chose what the rules are set to at first. The
details are the builder's.

## Intent

People in the bot's groups play UNO with each other without leaving Telegram.
It is for fun, next to the games of chance the bot already has. (The why is the
builder's reading; the owner has not corrected it.)

## Goals

- `/uno` in a group leads to a game that 2 to 10 of its members play live on
  their phones or in Telegram on a computer.
- The server decides everything: a changed page can neither see other people's
  cards nor make a move the rules forbid.
- A restart or a deploy of either program does not lose a game.
- Without the game's settings the bot behaves exactly as before.

## Non-goals

- Computer opponents, scores across games, a leaderboard, house rules beyond
  the two choices below, sounds, private messages about whose turn it is.
- Playing outside a group, or with people from different groups.

## Anti-goals

- The program that faces the internet holds the bot's token or the database.
- Anything else on the same server gets slower, or the server's IP address
  leaks through the game's address or this public repository.
- A group flooded with messages about the moves of a game.

## Approaches

How the game is hosted:

1. **Inside the bot, one program.** The least to deploy, and no connection to
   design. But the process with the token would face the internet, and every
   restart of the bot would cut the games off. The builder's first proposal.
2. **Two programs in one repository, side by side on one server, connected
   locally** (picked by the owner). The bot keeps Telegram, the token and the
   access list; the web server keeps the page and the games. Costs a second
   service and a deploy that carries two binaries.
3. **On Cloudflare (Workers and Durable Objects).** Needs no domain and no
   server, but is a second platform and cannot be reached locally.

How the two connect (the builder's pick):

1. **HTTP on 127.0.0.1, the web server always asking and the bot answering**
   (picked). Two calls cover everything, there is no connection to keep alive,
   and either side can restart at any time. Works on Windows, where the owner
   develops.
2. **A Unix socket.** Slightly tighter, but tokio has none on Windows.
3. **One lasting two-way connection.** Needs reconnecting, matching answers to
   questions and queues on both sides, for nothing the first one lacks.

## The parts

```
Telegram ──long polling── bot ◄──HTTP, 127.0.0.1── uno ◄──Tailscale Funnel ◄── page
                      token, bot.db              games, page        HTTPS, WebSocket
```

One Cargo workspace. The bot stays at the root, so its paths, CI and history do
not move; two members are added:

- `uno/`: the web server, binary `ultra-uno`. The rules are a module with no
  network or clock in them. The page (HTML, CSS and JavaScript modules, no
  build step and no framework) lives in `uno/page/` and is built into the binary.
- `uno-link/`: the types of the two local calls, used by both programs, so that
  they cannot drift apart.

Rust for the web server too: it shares those types and the toolchain, and takes
a few megabytes of memory on a server that has 2 GB for everything.

### The two local calls

Both are `POST` with JSON to the bot's listener, with the shared secret in a
header, compared in constant time. The bot refuses anything without it.

**`/enter`**: "who is this, and may they in?" Carries the table's code and the
`initData` Telegram gave the page. The bot checks the signature with its token,
that the data is at most 24 hours old, that its `start_param` is that code,
that the table is the newest of its group, that the group is still served
(`access::serves`), and that the person is in the group (`getChatMember`).
Answers with the person's id and first name, the id of the table's host and the
last round the bot has heard of (0 for a new table), or with a refusal:
`expired`, `unknown_table`, `not_a_member`, `not_served`. A web server that
does not know the table opens it at the round after that one.
When Telegram cannot say whether they are a member (it promises that only to
admin bots), they are let in: the code is unguessable and was posted only there.

It is asked once per opening of the page. The web server then gives the page a
random key, kept with the table on disk, and a page that lost its connection
comes back with the key alone. So people stay in their game while the bot
restarts. Somebody opening the page at that moment sees "one moment" while the
web server repeats the call.

**`/table`**: "this is how the table stands". Carries the code, the round, and
one of `waiting`, `playing`, `finished`, `closed`, with the names of the players
and, when finished, the cards each has left. The bot redraws the group's message.
Answers `ok`, or `gone` when the group has a newer table or is no longer served;
the web server then closes its own. Sent on every change and every 5 minutes
until the table is closed; a call that fails is repeated with the latest state
until it gets through. A closed table stays closed: the bot takes the button off
its message and answers `unknown_table` for its code.

Before posting a table the bot asks the web server for `GET /health`, so
`/uno` says "the game is not available now" instead of posting a dead link.

## Behaviour

### In the group

`/uno` posts a message with the players so far and a button, "Приєднатися".
The button is a link, `https://t.me/<bot>/<app>?startapp=<code>`: buttons that
open a Mini App directly work only in private chats. The code is 128 random
bits.

The message is edited, never repeated: who has joined, then "the game is on"
with the players and a button to open it, then the result with the places and
"Зіграти ще". No message is edited more often than once in 3 seconds; the last
state always gets through.

One live table per group: one that is waiting or playing. `/uno` while there is one posts a fresh message for
the same table and drops the button from the old one, which also covers a
message somebody deleted. A table the bot has heard nothing about for 15 minutes
no longer counts, or 30 minutes for one nobody has opened. In a private chat
`/uno` answers that it is for groups. `/uno` is in the `/` menu and in
`/about` only when the game is set up.

### Before the game

Opening the link seats the person. The page shows who is there. "Почати" belongs
to whoever sent `/uno`; while they are not there, to the first who is. It works
from 2 players; the eleventh is told that the table is full and may watch. Closing
the page for more than 30 seconds gives up the seat. A table where nobody
started a game for 30 minutes closes.

Whoever may start the game also chooses its rules, and everybody sees them:

- **Passing cards on**: no, a Draw Two only (at first), or a Draw Two and a
  Wild Draw Four.
- **Playing**: to the first without cards, or to the last with them (at first).

The table keeps the choice for its next rounds. "Як граємо" tells the rules as
they are chosen, and which mark is which colour.

### The rules

The official ones but for the two choices above, 108 cards: in each of four colours one 0, two each of 1 to 9,
two Skip, two Reverse and two Draw Two; four Wild and four Wild Draw Four.

- Random order of players, 7 cards each. The first card up is always a number:
  others go back into the deck.
- On a turn: play a card that matches the colour, the number or the symbol, or a
  Wild, or draw one. A drawn card that fits may be played at once or kept; no
  other card may be played after drawing. Drawing is allowed with a playable
  card in hand.
- Skip, Draw Two (the next draws two and misses the turn), Reverse (with two
  players it works as Skip), Wild (choose the colour).
- Wild Draw Four only without a card of the current colour. The server enforces
  that, so there is no challenge.
- **Passing cards on**, where it was chosen: a Draw Two is answered with a Draw
  Two of any colour, and the next player faces the sum. With both kinds chosen,
  a Wild Draw Four answers either, also with a card of the current colour in
  hand, and only another one answers it. Whoever has an answer plays it or takes
  all the cards from the deck and misses the turn; whoever has none takes them
  at once. When somebody leaves instead, nobody has to take them any more.
- **УНО!** Whoever is about to play their second-to-last card, or just has,
  presses "УНО!". If they have not, then 2 seconds after the card everybody
  else who plays gets a "Спіймати!" button; the first to press it makes them
  draw two. It stays while the others move, until whoever forgot says "УНО!"
  after all, makes their own next move, or has to take cards: when it ended
  with the next player's move, a quick table never saw it. Several may have
  forgotten at once; the button names whoever forgot first.
- The deck runs out: the played cards except the top one are shuffled into a new
  one. Nothing left to draw means drawing nothing.
- The first without cards wins. Then the game ends and the others are placed by
  the cards they have left, equal numbers sharing a place; or, when it is
  played to the last, whoever gets rid of their cards takes the next place and
  watches, until one is left. A last card works as any other: it makes others
  draw, and may be answered.
- With two still playing, a Reverse is a Skip, however many began.

### Slow and missing players

60 seconds for a turn. When they run out, the player draws a card, or all those
due, and the turn passes (after drawing it only passes). Two in a row and they are out: their
cards go under the deck. "Вийти" does the same at once. The last one left takes
the best place still free, so a game everyone walked away from ends by itself. A lost connection changes
nothing but a mark next to the name; the page reconnects and shows the state as
it is. After a restart of the web server the current turn gets its 60 seconds
anew, and the seats of a waiting table their 30.

Somebody removed from the group during a game may finish that game.

Whoever opens the link during a game they are not in watches it, without seeing
any hand. "Сісти за стіл" gives them seven cards and the last turn of the round,
while the game has had fewer than ten players, there are seven cards to deal, and
nobody is done yet. Whoever left a game cannot come back into it.

A game saved before there was a choice goes on by the rules it began with: no
passing on, and to the first.

### After the game

The page shows the places and "Зіграти ще". Pressing it opens the next round of
the same table with whoever presses it too, and the first to press is its host.
The bot sees a higher round in `/table` and posts a new message, leaving the
result in the old one. A finished table can be played again for an hour, then
it closes. `/uno` during that hour starts a new table, and whoever is still
looking at the old result is told that the group has a new game.

### The history and the chat

The players asked for both after they could not follow why a chosen colour was
gone, and wanted to talk over the game "as on a stream".

**The history** is everything that happened in the game, for everybody at the
table: who played which card and what colour they chose, who drew how many cards,
never which. A page asks for it when somebody opens it, so it does not burden
every move. It is saved with the table, stays through the result and the next
lobby, and begins anew with the next game. After 600 entries the oldest go.

**The chat** is for players and watchers alike, before, during and after a game.
A line is plain text of up to 200 characters; a person may say 5 in 10 seconds.
Whoever comes in finds the last 50. It is kept in memory only: it is not written
to disk or to the log, the bot and the group do not hear of it, and it goes with
the table or with a restart of the server. A line of chat is not a move, so it
neither saves the game nor keeps a table open longer.

### The page

Four screens: loading and refusals, the lobby, the table, the result. Everything
in Ukrainian, in the tone of `src/texts.rs`.

```
 Оля 5   ▶ Макс 2   Іра 7
         Макс's turn
      [deck]  [ 7 ]   ● red
     what has just happened
 0:42                  leave
 [3] [7] [⊘] [+2] [★]   УНО!
```

- A phone held upright first, from 320 px wide; also Telegram on a computer
  and in a browser. Hands of 20 cards and tables of 10 people must stay usable.
- Cards that can be played stand out, the rest are dimmed; a tap plays one. A
  Wild asks for the colour first. While others play, the whole hand is a little
  grey, lighter than a dimmed card, so that one can still plan.
- Colours are told apart by a mark as well, not by colour alone. A Wild on the
  pile is painted in the colour chosen, with its mark large and a small flower of
  all four in the corner, and a colour that is named has its mark beside it.
- Whose turn it is stands right under the players, so that one look tells it;
  the players asked for it there. One's own turn is on yellow, and so is the
  clock in its last 10 seconds, with one more vibration.
- What the last move did to somebody hangs on them until the next one: `+4` for
  cards taken because of a card or for being caught, the sign for a missed turn.
- Four large arrows on the cloth show the direction of play; when it changes, the
  cloth turns an eighth of a turn the new way.
- What has just happened stands on strips of light paper above the hand; what
  concerns the person themself is on yellow ones.
- The history opens over the table and from the result, newest first: a small
  face of each card, who took how many, who was caught. It follows the game
  while it is open and keeps the place one reads at.
- The chat floats up over the side of the table, at most four lines for 6 seconds
  each, never over the hand and never in the way of a tap; a switch, remembered
  on the device, turns this off. Its panel leaves the hand and the turn free, has
  the field on top, where no phone's keyboard covers it, and a row of quick words
  that are sent at once. What was not taken stays in the field.
- The buttons above the hand stay in one row, and the hand never moves when one
  of them comes or goes.
- What is due stands on the pile as a number, and those who are done have their
  medal instead of the number of cards.
- Motion for a card played, drawn or dealt; none with `prefers-reduced-motion`.
  A short vibration when the turn comes.
- Telegram's swipe down does not close the page mid-game, and closing asks first.
- Card art drawn for this project: UNO's own belongs to Mattel.

The page gets a full picture of the table as its own player may see it: the own
hand, and only the number of cards of the others. Every move names the state it
was made in, so a double tap or a late one does nothing.

## Constraints

- **The address.** A Mini App needs HTTPS and a name, and the server's IP must
  stay hidden, so a direct DNS record is out. The owner wants a free one:
  Tailscale Funnel gives a fixed `<machine>.<tailnet>.ts.net` with a certificate
  and passes the traffic through its own relays, which hide the IP. A domain
  behind Cloudflare works the same way and can replace it later. Cloudflare drops
  a WebSocket silent for 100 seconds, so the server pings every 30.
- **Telegram** does not tell a page opened by link which group it came from.
  The code of the table does.
- **The server** has one processor and 2 GB, and its other services come first.
  Nothing is built on it.
- **The repository is public**: no address of the server, no domain, no secrets.

## Running it

| Setting | Program | Purpose |
|---|---|---|
| `UNO_APP` | bot | The app's short name from @BotFather. Without it the game does not exist |
| `UNO_SECRET` | both | The shared secret of the local calls, at least 32 characters |
| `UNO_BOT_ADDR` | both | Where the bot listens, default `127.0.0.1:7201` |
| `UNO_WEB_ADDR` | both | Where the web server listens, default `127.0.0.1:7200` |
| `UNO_DATA_DIR` | uno | Where the games are kept, default `data/uno` |

Both refuse to listen anywhere but on a loopback address. `UNO_APP` without
`UNO_SECRET` is an error at the start, like `API_ID` without `API_HASH`.

**The service.** `ultra-uno.service` runs under a user of its own that can read
neither the bot's `.env` nor `bot.db`, with the bot's low weights, 64 MB of
memory, and no network but the loopback (`IPAddressDeny=any`,
`IPAddressAllow=localhost`).

**Games on disk.** One JSON file per table, replaced whole after every move
and read back at the start.

**Limits.** 500 connections, 3 per person, 2 KB per message (8 KB for the first,
which carries `initData`), 20 messages a second; a connection that has not entered within 10 seconds is closed. The
origin of a WebSocket must be the host it was opened on. The page's content
policy allows scripts from itself and `telegram.org` only, and framing by
Telegram's web clients only.

**Deploys.** CI builds both binaries, and the Deploy workflow sends both in one
archive. `deploy.sh` checks it, puts both in place, restarts only the program
that changed, waits for the bot's `running as @` and the web server's `/health`,
and puts both back if either fails. It still takes a lone binary, so older
deploys can be re-run, and skips the web server while its service is not
installed. The script and the unit are copied to the server by hand before the
first such deploy.

**By hand, once**, with steps in the README: Tailscale and its Funnel on the
server, `/newapp` in @BotFather, the user, the service and the settings.

## Trying it without Telegram

A development-only stand-in for the bot answers `/enter` with made-up people, so
several browser tabs can play each other on one machine. It is a separate
example program: neither real one has a way around the sign-in.

## Checks

- The rules: a test for each one above, and random games played to the end that
  keep all 108 cards and always finish.
- What each player is sent holds nobody else's cards.
- The sign-in: a known good `initData`, a changed one, an old one, one for
  another table.
- The two programs against stand-ins of each other: refusals, retries, `gone`,
  a restart in the middle of a game.
- In a browser: full games of 2, 3 and 10 players by different rules, on a small
  phone's screen and a wide one; pages left open while the server is replaced.
- With real Telegram, by the owner's go-ahead: opening from a group on a phone,
  and whether `signature` is part of the signed data, as the builder believes.

## Left to the builder

Module layout, the format of the messages between the page and the server, the
look of the table and the cards, the exact wording, the crates.
