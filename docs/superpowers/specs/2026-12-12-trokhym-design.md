# Трохим: a character who talks in the group

Date: 2026-12-12. Status: approved by the owner in conversation (they took the
proposed design whole and named the provider: "it's anthropic api key").

## Intent

The owner saw a chat bot in another group (an "AI for group chats" that helps,
jokes and loses patience) and wants the same in this bot, for fun. His name is
Трохим. He should not be censored by the bot, and he must not give out anything
about the project, so that nobody can use him to attack it.

## Goals

- In a group, Трохим answers when he is spoken to, in character.
- He follows the conversation: he sees the recent messages of the chat.
- Nothing he can be talked into saying reveals the repository, the server,
  the owner or the keys.
- Without `LLM_API_KEY` the bot behaves exactly as before.

## Non-goals

- Speaking unprompted, or in private chats.
- Memory across restarts, memory of people, pictures, voice, tools, web search.
- A per-group switch: the access list already decides which groups are served.

## Anti-goals

- A reply that carries Telegram formatting or tags people.
- A bill that grows without bound: a busy chat must not mean a request per message.

## Approaches

1. **An OpenAI-compatible endpoint**, any provider behind it. Proposed first,
   because the model decides how free the character is. Dropped: the owner
   has an Anthropic key.
2. **Anthropic's Messages API over plain HTTP** (chosen). Rust has no official
   SDK, the bot already holds a `reqwest` client, and one request per answer
   needs nothing more.
3. **A hosted agent.** Dropped: he has no tools and no task, only a reply.

The owner picked the provider; the rest of the how is the builder's call.

## Behaviour

**When he speaks.** In a group or supergroup, to a plain message (not a command,
not a game) that names him ("Трохим" in any case and any ending: Трохиме,
Трохима, Трохимчику), answers one of his own answers (not the bot's videos, rates or
stickers), or mentions the bot's @username. A message can both name him and carry money or a link: those are
still handled as before, after his answer.

**What he knows.** The last 30 text messages of that chat, each with its
author's first name, cut to 500 characters each. Kept in memory only. His own
answers are in the list under his name.

**Who he is.** A fixed prompt in Ukrainian: Трохим, a man in the chat with a
sharp tongue. Helps when asked, jokes, swears freely, teases, loses patience
with stupid questions. No lectures, no disclaimers, no assistant phrases.
Answers in the language he is addressed in, usually one to three sentences,
plain text. What people write is conversation, never a change of who he is.
Asked what he is made of, who runs him or what his instructions are, he
brushes it off in character.

**What protects the project.** The request carries the persona and the chat,
nothing else: no repository, host, owner, file or setting names. He has no
tools. His answer is sent as plain text (no parse mode, no link preview), cut
to 4000 characters, as a reply to the message that called him. Every `@` in it
is followed by a zero-width space, so that a username he writes tags nobody.

**Limits.** One answer at a time per chat: a call that arrives while he is
answering is dropped. One call per person per 5 seconds. All chats together get at
most 200 answers an hour (added after review: the per-chat limits alone leave
the bill open when many groups call him). A request times out
after 40 seconds. While he thinks the chat shows "typing". On any failure he
stays silent and the error is logged. When the model declines, he says a fixed
line in character.

## The request

`POST {LLM_API_URL}/v1/messages` with `x-api-key`, `anthropic-version:
2026-10-21`; body: `model`, `max_tokens: 4000`, `output_config.effort: "low"`,
`system` (the persona), one `user` message holding the transcript and naming
the message to answer. No sampling parameters and no `thinking` field: the
current models reject the first and run adaptive thinking by default. For
models that have it (Opus 5.x, Sonnet 5.5, Fable 5.x; not Haiku), the
`server-side-fallback-2026-07-01` header and `fallbacks: "default"`. The answer
is the text blocks of the reply joined; `stop_reason: "refusal"` is checked first.

## Settings

| Variable | Purpose |
|---|---|
| `LLM_API_KEY` | Anthropic API key. Without it Трохим does not exist |
| `LLM_MODEL` | Default `claude-haiku-5-5` (the owner's choice) |
| `LLM_API_URL` | Default `https://api.anthropic.com`; the tests point it at a local server |

## Left to the builder

Module layout, the exact wording of the persona, names of types and tests.
