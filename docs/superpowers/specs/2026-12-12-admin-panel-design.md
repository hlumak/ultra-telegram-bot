# Admin panel: deciding who may use the bot

Date: 2026-12-12. Status: approved by the owner in conversation.

## Intent

Today anyone can add the bot to any group or write to it privately, and it
serves everyone alike. The owner (@v_hlumak) wants to decide who uses it, from
a private chat with the bot. The assumed reason (the owner did not correct it):
strangers should not spend a small server on downloads and stickers.

## Goals

- The bot works only in approved groups and in private chats with approved people.
- The owner approves, denies and revokes access from their private chat with the bot.
- Deploying the change does not silently break groups that already use the bot.

## Non-goals

- Per-person rules inside a group: in an approved group every member may use the bot.
- Several admins, roles, or an admin interface outside Telegram.
- Limits or quotas per group or person.

## Anti-goals

- A stranger being able to reach the panel or approve themselves.
- The bot talking in a group that was not approved (it stays silent there).
- Spamming the owner: one request per group or person, not one per message.

## Behaviour

**Closed by default.** A message or button press from a chat that is not
approved is not handled.

**Requests.** When the bot is added to a group that is not approved, or first
hears a message in one, it says nothing there and sends the owner a private
message with the group's name, who added it (when known) and two buttons:
"Allow" and "Deny and leave". Deny makes the bot leave the group. A stranger
writing privately gets one short "access is by approval" reply, and the owner
gets the same kind of request with "Allow" and "Deny". A denied person is
remembered, gets no further replies and causes no further requests. A group
that was denied and adds the bot again causes a new request.

**The panel.** `/admin` in the owner's private chat lists the approved groups
and people, each with a remove button. Removing a group makes the bot leave it;
removing a person closes their private chat with the bot. From anyone else, and
anywhere else, `/admin` does nothing. It is not in the `/` menu.

**The owner** is recognised by numeric account id, set once in the server
settings (`ADMIN_ID`). A username can change hands, so it is not used. The
owner's own private chat is always allowed. Without `ADMIN_ID` the bot stays
open to everyone, as today, and says so in its log at startup.

**Existing groups.** Groups the bot already holds data for (a tag message, a
sticker pack, a games opt-out) are approved on the first start with the new
version. Any other group it is already in causes a request on its first message.

## Approaches

1. **Access list in the bot's database, requests with buttons, `/admin` list**
   (picked). Fits how the bot already stores per-group data and already handles
   button presses; the owner never types an id.
2. **A list of ids in the server settings.** No new code paths, but every
   change means editing a file on the server and restarting, and the owner must
   find chat ids by hand. Not a panel.
3. **Commands only (`/allow <id>`, `/deny <id>`).** Less to build than buttons,
   but the owner must learn ids from somewhere; the request message with buttons
   is what makes the feature usable.

The owner handed over the how; 1 is the builder's pick.

## Left to the builder

- Table layout, and how pending requests are told apart from approved and denied.
- Wording of the Ukrainian texts, in the tone of the existing ones.
- How the button presses of the panel share the callback route with the
  existing "remove" button.
- Whether the panel edits its message in place after a press or sends a new one.
- Tests, in the style of the existing ones (mock Telegram server).
