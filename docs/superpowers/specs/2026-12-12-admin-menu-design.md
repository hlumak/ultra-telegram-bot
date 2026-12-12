# Admin menu: a panel the owner can navigate

Date: 2026-12-12. Status: approved by the owner in conversation ("go ahead").
Builds on `2026-12-12-admin-panel-design.md`, which stays in force.

## Intent

`/admin` is one message with a flat list and a button per chat: no navigation,
no page for one group, no confirmation before the bot leaves a group, and
nothing past 80 entries. The owner wants a menu in their private chat with the
bot to manage the lists "and other functionality". Asked what else, they
approved the proposal below as it stands; nothing more was named.

## Goals

- `/admin` opens a menu that redraws in place as the owner taps.
- Every chat on the list is reachable, however many there are.
- The owner can see what the bot holds for a group before deciding about it.
- One mis-tap cannot pull the bot out of a group.

## Non-goals

- Editing a group's tag message, sticker pack or games list from the menu.
- Adding a chat by id, broadcasting, statistics of use, several admins.
- Changing how requests arrive: they stay separate messages with Allow / Deny.

## Anti-goals

- Anyone but the owner seeing or operating any screen.
- A menu that sends a new message per tap and floods the chat.

## Behaviour

**Home.** `/admin` (owner, private chat) sends:

```
🔐 Адмін-панель
[⏳ Запити (2)]
[👥 Групи (5)]  [👤 Люди (3)]
[🚫 Відхилені (1)]
[ℹ️ Стан бота]
```

Counts are live. Every later screen replaces this message in place.

**Sections.** A section lists its chats ten per page, one button per chat
(the name, cut if long; the id while the name is unknown), then `◀ 2/3 ▶`
when there is more than one page, then "Back to menu". An empty section says so.

**A page per chat.** Name, id, where it stands and since which date; for a
group also whether it has a tag message and a sticker pack (with a link to
the pack). Buttons by standing:

- waiting: Allow · Deny (for a group: deny and leave)
- allowed: Remove (for a group: remove and leave)
- denied: Allow · Remove from the list
- always: Back (to the page of the section it was opened from)

**Confirmation.** Removing an allowed group first asks "Remove «name»? The bot
will leave it." with Yes / Cancel. Nothing else asks: denying a waiting group
is what the request is for, and a removed person can simply ask again.

After Allow the page of the chat is shown again in its new standing; after
Deny or Remove the owner lands back on the section's list.

**Bot status.** Version, whether downloads work, whether tagging and the games
are set up, and how many chats are in each section.

**Only for the owner.** `/admin` is listed in the `/` menu of the owner's
private chat with the bot and nowhere else. A tap by anyone else is answered
and changes nothing. A button of a panel sent by the previous version opens
the home screen.

**Stale buttons.** A tap about a chat that is no longer on the list says so
and shows the section's list.

## Approaches

1. **One message, redrawn in place, state in the buttons' data** (picked).
   Nothing to remember between taps, survives restarts, keeps the chat clean.
2. **A reply keyboard (buttons in place of the keyboard).** Always at hand,
   but every tap sends a message and every answer is another one; lists with
   pages do not fit.
3. **A Telegram Mini App.** The richest interface, but needs a web server and
   HTTPS on a machine that today only makes outgoing connections.

The owner handed over the how; 1 is the builder's pick.

## Left to the builder

- The format of the buttons' data, within Telegram's 64 bytes.
- Ukrainian wording, in the tone of the existing texts.
- How dates are written (day.month.year, UTC is fine).
- Whether lists are paged in SQL or in memory (the list is dozens of rows).
