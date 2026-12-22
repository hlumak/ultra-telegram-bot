// The page: shows how the table stands and says what the person does.

import { back, doily, face, svg } from './cards.js';
import { connect } from './net.js';
import {
  COLORS, MARK, NOPE, NOTICE, NOT_CONNECTED, PAST, QUICK, SILENCE, WILD4_WAITS,
  cardName, cards, colorName, help, medal, news, owing,
} from './text.js';

const TURN_MS = 60_000;
/** So little left of one's own turn is worth a warning. */
const LATE_MS = 10_000;
/** The least of a card in hand that must stay in sight to be tapped. */
const FINGER = 44;
/** A tap so soon after another is the rest of a double tap, not a wish of its own. */
const DOUBLE_TAP = 400;

const $ = (id) => document.getElementById(id);
const telegram = window.Telegram?.WebApp;
const still = matchMedia('(prefers-reduced-motion: reduce)');

let send = () => false;
/** What the server showed last. */
let view = null;
/** The step a move was already made in: a second tap does nothing. */
let movedIn = null;
/** When the person last moved, or was asked for a colour. */
let actedAt = -DOUBLE_TAP;
const isDoubleTap = () => performance.now() - actedAt < DOUBLE_TAP;
let deadline = 0;

// --- Telegram around the page

function dress() {
  const since = (version) => telegram.isVersionAtLeast(version);
  telegram.ready();
  telegram.expand();
  if (since('6.9')) telegram.setHeaderColor('#3a2148');
  if (since('6.1')) telegram.setBackgroundColor('#3a2148');
  if (since('7.10')) telegram.setBottomBarColor('#3a2148');
  if (since('7.7')) telegram.disableVerticalSwipes();
}

function guardClosing(guarded) {
  if (!telegram.isVersionAtLeast('6.2') || telegram.isClosingConfirmationEnabled === guarded) return;
  telegram.isClosingConfirmationEnabled = guarded;
}

function buzz(kind) {
  if (!telegram.isVersionAtLeast('6.1')) return;
  if (kind === 'turn') telegram.HapticFeedback.notificationOccurred('success');
  else if (kind === 'late') telegram.HapticFeedback.notificationOccurred('warning');
  else telegram.HapticFeedback.impactOccurred('light');
}

// --- What the person chose on this device. A browser may keep nothing, or refuse to be asked.

function recall(name) {
  try {
    return localStorage.getItem(name);
  } catch {
    return null;
  }
}

function remember(name, value) {
  try {
    localStorage.setItem(name, value);
  } catch {
    // Then it holds until the page is closed.
  }
}

// --- Small tools

/** A name as people wrote it: never markup, and its direction stays its own. */
function named(name) {
  const element = document.createElement('bdi');
  element.textContent = name;
  return element;
}

function make(tag, className, ...children) {
  const element = document.createElement(tag);
  if (className) element.className = className;
  element.append(...children);
  return element;
}

const mark = (color) =>
  svg('svg', { viewBox: '0 0 24 24', 'aria-hidden': 'true' }, svg('use', { href: `#mark-${color}` }));

/** The parts of a line of news, as they are shown. */
const phrase = (parts) => parts.map((part) => {
  if (part.color) return make('span', 'swatch', make('i', `paper-${part.color}`, mark(part.color)), colorName(part.color));
  return part.id === undefined ? part : named(nameOf(part.id));
});

/** Makes the children of `parent` be `wanted`, moving only what is out of place. */
function arrange(parent, wanted) {
  for (const child of [...parent.children]) if (!wanted.includes(child)) child.remove();
  wanted.forEach((child, place) => {
    if (parent.children[place] !== child) parent.insertBefore(child, parent.children[place] ?? null);
  });
}

let hintTimer = 0;
function hint(text) {
  if (!text) return;
  clearTimeout(hintTimer);
  $('hint').textContent = text;
  hintTimer = setTimeout(() => ($('hint').textContent = ''), 2600);
}

function screen(name) {
  // What was said about one screen makes no sense on the next.
  if ($(name).hidden) $('hint').textContent = '';
  for (const section of document.querySelectorAll('main > section')) section.hidden = section.id !== name;
  if (name === 'notice') $('chat').close();
}

function notice(kind) {
  const [title, text] = NOTICE[kind];
  $('notice-title').textContent = title;
  $('notice-text').textContent = text;
  $('notice-close').hidden = kind === 'loading' || kind === 'wait' || kind === 'outside';
  screen('notice');
}

const nameOf = (id) =>
  (view.players ?? view.seats ?? view.places ?? []).find((person) => person.id === id)?.name ?? '';

// --- Before and after a game

function showPlaces(list, places) {
  arrange(list, places.map(({ place, id, name, cards: left }) => {
    const how = left === 0 ? '' : left === null ? 'поза грою' : cards(left);
    const who = make('span', 'who', named(name), id === view.you ? ' (ви)' : '');
    return make('li', '', make('b', '', medal(place)), who, make('span', 'left', how));
  }));
}

function showRules() {
  const { elements } = $('rules');
  elements.stack.value = view.rules.stack;
  elements.to_last.value = String(view.rules.to_last);
  for (const choice of $('rules').children) choice.disabled = view.starter !== view.you;
  if ($('help').open) showHelp();
}

const showHelp = () => $('help-rules').replaceChildren(...help(view.rules).map((text) => make('li', '', text)));

function showLobby() {
  screen('lobby');
  arrange($('seats'), view.seats.map(({ id, name, here }) =>
    make('li', here ? '' : 'away', named(name), id === view.you ? ' (ви)' : '')));

  const own = view.starter === view.you;
  const text = $('lobby-text');
  if (view.seats.length === 0) text.textContent = 'За столом поки нікого.';
  else if (view.seats.length === 1) text.textContent = 'Потрібен ще хоча б один гравець. Кличте людей у групі!';
  else if (own) text.textContent = 'Усі зібралися? Починайте!';
  else text.replaceChildren('Гру починає ', named(nameOf(view.starter)), '.');
  if (!view.seated && view.full) text.textContent = 'За столом уже десятеро. Ви зможете дивитися гру.';

  showRules();
  $('start').hidden = !own;
  $('start').disabled = !view.may_start;
  $('sit').hidden = view.seated || view.full;
  $('stand').hidden = !view.seated;
  $('last').hidden = view.last.length === 0;
  showPlaces($('last').querySelector('ol'), view.last);
}

function showResult() {
  screen('result');
  const first = view.places.find(({ place }) => place === 1);
  if (first?.id === view.you) $('winner').textContent = 'Ви перемогли!';
  else $('winner').replaceChildren('Перемога: ', named(first?.name ?? ''));
  showPlaces($('result').querySelector('ol'), view.places);
}

// --- The game

const chips = new Map();
/** What the last move did to whom, by their id. It stands on them until the next move. */
const hits = new Map();

function noteHits(events) {
  const met = (what, id) => events.some((event) => event.what === what && event.player === id);
  for (const { what, player, count } of events) {
    const hit = hits.get(player) ?? { took: 0, missed: false };
    // One card taken for want of a fitting one is no blow, nor are the first cards of a latecomer.
    const penalty = !met('joined', player) && (count > 1 || met('skipped', player) || met('caught', player));
    if (what === 'skipped') hit.missed = true;
    else if (what === 'drew' && penalty) hit.took += count;
    else continue;
    hits.set(player, hit);
  }
}

/** What hangs on the lower edge of a player: how the last move hit them, and their "УНО!". */
function tags({ id, called, cards: left }) {
  const { took, missed } = hits.get(id) ?? {};
  const hit = make('span', 'hit', ...(took ? [`+${took}`] : []),
    ...(missed ? [svg('svg', { viewBox: '0 0 24 24' }, svg('use', { href: '#sign-skip' }))] : []));
  // The log has it in words.
  hit.setAttribute('aria-hidden', 'true');
  return [...(took || missed ? [hit] : []), ...(called && left === 1 ? [make('span', 'said', 'УНО!')] : [])];
}

/** Seats the players in even rows: five across on a phone, all in one on a wide screen. */
function seatPlayers() {
  const count = view.players.length;
  const rows = Math.ceil(count / (innerWidth >= 544 ? 10 : 5));
  $('players').style.setProperty('--across', Math.ceil(count / rows));
}

function showPlayers() {
  const start = Math.max(0, view.players.findIndex(({ id }) => id === view.you));
  const order = [...view.players.slice(start), ...view.players.slice(0, start)];
  $('players').dataset.way = view.clockwise ? 1 : -1;
  arrange($('players'), order.map((player) => {
    const chip = chips.get(player.id) ?? make('li');
    chips.set(player.id, chip);
    const turn = player.id === view.turn;
    chip.className = player.out ? 'gone' : player.place ? 'done' : turn ? 'turn' : '';
    if (turn) chip.setAttribute('aria-current', 'true');
    else chip.removeAttribute('aria-current');
    const name = make('span', 'name', player.id === view.you ? 'Ви' : named(player.name));
    const count = make('span', 'count', String(player.out ? '–' : player.place ? medal(player.place) : player.cards));
    count.append(make('span', 'unseen', ' ', player.out ? 'поза грою' : player.place ? 'місце' : `${cards(player.cards).split(' ')[1]} у руці`));
    chip.replaceChildren(name, count);
    if (!player.here && !player.out && !player.place) chip.append(make('span', 'afk', make('span', 'unseen', 'не на звʼязку')));
    chip.append(make('span', 'tags', ...tags(player)));
    return chip;
  }));
  for (const id of chips.keys()) if (!order.some((player) => player.id === id)) chips.delete(id);
  seatPlayers();
}

/** Whether the last seconds of this turn were already told of. */
let warned = false;

let cloth = '';
function showMiddle() {
  const laid = `${view.color} ${view.clockwise}`;
  if (laid !== cloth) {
    cloth = laid;
    $('cloth').replaceChildren(doily(view.color, view.clockwise ? 1 : -1));
  }
  const pile = $('pile');
  if (pile.dataset.card !== String(view.top.id)) {
    pile.dataset.card = view.top.id;
    // The card before stays under the one that flies in.
    pile.replaceChildren(...[pile.lastElementChild].filter(Boolean), face(view.top, view.color));
  }
  const way = view.clockwise ? 'за годинниковою стрілкою' : 'проти годинникової стрілки';
  pile.setAttribute('aria-label',
    `Зверху ${cardName(view.top)}. Колір: ${colorName(view.color)}. Хід іде ${way}.${
      view.owed ? ` Хто не відповість, бере ${cards(view.owed)}.` : ''}`);
  $('owed').hidden = !view.owed;
  $('owed').textContent = `+${view.owed}`;

  const mayDraw = isOwnTurn() && view.drawn === null;
  $('deck').disabled = !mayDraw;
  $('deck').classList.toggle('offered', mayDraw && (view.owed > 0 || !view.hand.some((card) => card.playable)));
  $('deck-text').textContent = `Взяти ${view.owed ? cards(view.owed) : 'карту'}`;
}

const isOwnTurn = () => view.playing && view.turn === view.you;

const RANK = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'skip', 'reverse', 'draw2', 'wild', 'wild4'];
const order = ({ color, face: value }) => (color ? COLORS.indexOf(color) : 4) * 100 + RANK.indexOf(value);

const held = new Map();

function showHand() {
  const own = isOwnTurn();
  $('hand').classList.toggle('waits', !own);
  const sorted = [...view.hand].sort((one, other) => order(one) - order(other) || one.id - other.id);
  const buttons = sorted.map((card) => {
    let button = held.get(card.id);
    if (!button) {
      button = make('button', 'card new', face(card));
      button.type = 'button';
      button.addEventListener('click', () => tap(card.id));
      held.set(card.id, button);
    }
    button.classList.toggle('fits', card.playable);
    button.classList.toggle('dim', own && !card.playable);
    button.classList.toggle('fresh', card.id === view.drawn);
    const name = cardName(card);
    button.setAttribute('aria-label', card.playable ? `${name}, можна зіграти` : name);
    return button;
  });
  for (const id of [...held.keys()]) if (!view.hand.some((card) => card.id === id)) held.delete(id);
  arrange($('hand'), buttons);
  layHand();
}

/** The fewest rows of `count` cards that leave each of them within reach of a finger. */
function rowsFor(count, size, width, tallest) {
  const most = Math.max(1, Math.floor((width - size) / FINGER) + 1);
  const rows = Math.ceil(count / most);
  const each = Math.ceil(count / rows);
  const step = Math.min(size + 6, each > 1 ? (width - size) / (each - 1) : 0);
  // Rows cover each other when there is little room, down to a finger's height.
  const room = Math.min(innerHeight * 0.42, tallest) - size * 1.5 - 18;
  const rise = rows > 1 ? Math.max(FINGER, Math.min(size * 0.98, room / (rows - 1))) : 0;
  return { width, each, step, rise, height: rise * (rows - 1) + size * 1.5 + 18 };
}

function layHand() {
  const hand = $('hand');
  const buttons = [...hand.children];
  hand.hidden = buttons.length === 0;
  if (hand.hidden || !hand.offsetWidth) return;
  const size = innerWidth >= 640 && innerHeight >= 544 ? 88 : buttons.length > 6 ? 62 : 74;
  hand.style.setProperty('--held', `${size}px`);

  // Whether the hand scrolls is settled by its full width alone. Left to the browser, cards on
  // their way would bring a scrollbar, the scrollbar another layout, and so on without end.
  const tallest = parseFloat(getComputedStyle(hand).maxHeight);
  let laid = rowsFor(buttons.length, size, hand.offsetWidth - 12, tallest);
  const long = laid.height > tallest + 0.5;
  hand.classList.toggle('long', long);
  if (long) laid = rowsFor(buttons.length, size, hand.clientWidth - 12, tallest);
  const { width, each, step, rise } = laid;
  hand.style.height = `${laid.height}px`;

  const deck = $('deck').getBoundingClientRect();
  const from = hand.getBoundingClientRect();
  const fresh = buttons.filter((button) => button.classList.contains('new'));
  if (!still.matches) {
    for (const button of fresh) {
      button.style.transform = `translate(${deck.x - from.x}px, ${deck.y - from.y + hand.scrollTop}px)`;
    }
    hand.getBoundingClientRect();
  }
  buttons.forEach((button, place) => {
    const row = Math.floor(place / each);
    const inRow = Math.min(each, buttons.length - row * each);
    const left = (width - size - step * (inRow - 1)) / 2;
    button.classList.remove('new');
    button.style.transitionDelay = fresh.length > 2 ? `${fresh.indexOf(button) * 45}ms` : '';
    button.style.transform = `translate(${left + step * (place - row * each)}px, ${rise * row}px)`;
  });
}

function showPanel() {
  const own = isOwnTurn();
  const turn = $('turn');
  turn.classList.toggle('mine', own);
  const place = view.players.find(({ id }) => id === view.you)?.place;
  if (own) turn.textContent = view.owed ? `Вам +${view.owed}` : 'Ваш хід';
  else turn.replaceChildren('Ходить ', named(nameOf(view.turn)));
  $('role').textContent = place ? `Ваше місце: ${medal(place).replace('.', '')}` : view.playing ? '' : 'Ви дивитеся';

  $('leave').hidden = !view.playing;
  $('join').hidden = !view.may_join;
  $('uno').hidden = !view.may_call;
  $('catch').hidden = view.catch === null;
  if (view.catch !== null) $('catch').replaceChildren('Спіймати: ', named(nameOf(view.catch)));
  $('pass').hidden = !(own && view.drawn !== null);
}

function showClock() {
  if (view?.stage !== 'playing') return;
  const left = Math.max(0, deadline - performance.now());
  const seconds = Math.ceil(left / 1000);
  $('clock').textContent = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
  $('time').firstElementChild.style.transform = `scaleX(${left / TURN_MS})`;
  $('time').classList.toggle('short', left < 15_000);
  const late = isOwnTurn() && left <= LATE_MS;
  $('clock').classList.toggle('late', late);
  if (late && !warned) buzz('late');
  warned = late;
}
setInterval(showClock, 250);

function showNews() {
  const worth = { draw2: 2, wild4: 4 }[view.top.face];
  const events = view.events.map((event) =>
    event.what === 'played' && event.card === view.top.id
      ? { ...event, wild: view.top.color === null, passed: view.owed > worth ? view.owed : 0 } : event);
  const lines = news(events, view.you);
  if (isOwnTurn() && view.owed) lines.push({ own: true, parts: [owing(view)] });
  $('log').replaceChildren(...lines.slice(-2).map(({ own, parts }) =>
    make('p', own ? 'own' : '', ...phrase(parts))));
}

// --- The moves so far

function askPast() {
  if (!send({ type: 'history' })) $('moves').replaceChildren(make('li', 'none', NOT_CONNECTED));
}

function showPast({ round, entries }) {
  if (!$('past').open || round !== view.round) return;
  const moves = $('moves');
  const [far, height] = [moves.scrollTop, moves.scrollHeight];
  const lines = news(entries, view.you, true).reverse().map(({ own, card, color, parts }) =>
    make('li', own ? 'own' : '', make('span', 'tiny', ...(card ? [face(card, color)] : [])), make('p', '', ...phrase(parts))));
  moves.replaceChildren(...(lines.length ? lines : [make('li', 'none', PAST.empty)]));
  // New moves come in above: what is being read stays where it is.
  if (far > 0) moves.scrollTop = far + moves.scrollHeight - height;
}

// --- The chat

/** The server keeps as many lines. */
const LINES = 50;
const FLOATING = 4;
const FLOATS_FOR = 6000;
/** Colours of names, in the style sheet. */
const VOICES = 8;

let talk = [];
/** Whether the server has told what was said before this page came. */
let caughtUp = false;
let unread = 0;
/**
 * What was said and not answered yet, the oldest first: what was typed, or null for a quick word.
 * The server answers in the same order. What was typed stays in the field until it has come back.
 */
let asked = [];
let noteTimer = 0;

const spoken = ({ id, name, text }) =>
  make('p', `voice-${id % VOICES}`, make('b', '', named(name)), ' ', make('span', '', text));

function note(text) {
  clearTimeout(noteTimer);
  $('chat-note').textContent = text;
  noteTimer = setTimeout(() => ($('chat-note').textContent = ''), 4000);
}

function showUnread() {
  const open = $('chat').open;
  for (const button of document.querySelectorAll('[data-chat]')) {
    button.setAttribute('aria-expanded', open);
    button.setAttribute('aria-label', open ? 'Закрити чат' : unread ? `Чат, нових повідомлень: ${unread}` : 'Чат');
    const count = button.querySelector('.unread');
    count.hidden = !unread;
    count.textContent = unread > 9 ? '9+' : unread;
  }
}

function hearChat({ all, lines }) {
  const came = all && !caughtUp;
  if (all) caughtUp = true;
  // A server that was started anew has forgotten what we remember.
  if (all && lines.length === 0) {
    asked = [];
    return;
  }
  const same = (one, other) => one.id === other.id && one.text === other.text;
  const last = talk.at(-1);
  // What was said while the connection was lost is new, also when it is the first of all.
  const known = came ? lines.length - 1 : all && last ? lines.findLastIndex((line) => same(line, last)) : -1;
  const fresh = lines.slice(known + 1);
  const box = $('lines');
  const atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  if (all) {
    talk = lines;
    box.replaceChildren(...lines.map(spoken));
  } else {
    talk = [...talk, ...lines].slice(-LINES);
    if (talk.length === lines.length) box.replaceChildren();
    box.append(...lines.map(spoken));
    while (box.children.length > LINES) box.firstElementChild.remove();
  }

  for (const { id } of fresh) {
    const typed = id === view?.you ? asked.shift() : null;
    if (typed === undefined) continue;
    if (id === view?.you) $('chat-note').textContent = '';
    // What was typed since then stays.
    const words = $('words');
    if (typed && words.value.startsWith(typed)) words.value = words.value.slice(typed.length);
  }
  // Those of a connection that was lost are not answered any more.
  if (all) asked = [];
  if ($('chat').open) {
    if (atEnd) box.scrollTop = box.scrollHeight;
  } else {
    unread += fresh.filter(({ id }) => id !== view?.you).length;
    if (!all && view?.stage === 'playing' && $('floating').checked) lines.forEach(float);
  }
  showUnread();
}

/** Shows a line over the side of the table for a few seconds. */
function float(line) {
  const strip = spoken(line);
  $('floats').append(strip);
  while ($('floats').children.length > FLOATING) $('floats').firstElementChild.remove();
  setTimeout(() => strip.remove(), FLOATS_FOR);
}

/** Keeps the chat clear of the turn, of the hand and of a phone's keyboard. */
function placeChat() {
  const chat = $('chat');
  if (!chat.open) return;
  const button = [...document.querySelectorAll('[data-chat]')].find((one) => !one.closest('section').hidden);
  if (!button) return;
  const box = $('lines');
  const atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  const seen = window.visualViewport;
  const end = seen ? seen.offsetTop + seen.height : innerHeight;
  const playing = !$('table').hidden;
  const { left, right } = (playing ? $('middle') : button.parentElement).getBoundingClientRect();
  // The lobby may be scrolled, and the button with it.
  const top = Math.max(0, button.getBoundingClientRect().bottom) + 6;
  const panel = $('panel').getBoundingClientRect();
  // On a phone on its side the hand is beside the table, not under it.
  const under = playing && panel.left < right;
  let floor = under ? panel.top - 4 : innerHeight - 8;
  // With many players and cards there is no room to read: then the row of the clock gives way.
  if (under && floor - top < 150) floor = $('time').getBoundingClientRect().bottom;
  const width = Math.min(right - left, playing && right - left > 600 ? 304 : 416);
  const room = Math.max(60, Math.min(end - 6, floor) - top);
  chat.classList.toggle('tight', room < 240);
  Object.assign(chat.style, {
    // Beside the cards where the table is wide enough for both.
    left: `${playing && right - left > 600 ? right - width : left + (playing ? 0 : 12)}px`,
    top: `${top}px`,
    width: `${playing ? width : Math.min(width, right - left - 24)}px`,
    maxHeight: `${room}px`,
  });
  if (atEnd) box.scrollTop = box.scrollHeight;
}

function toggleChat() {
  const chat = $('chat');
  if (chat.open) {
    chat.close();
    return;
  }
  unread = 0;
  $('floats').replaceChildren();
  if (talk.length === 0) $('lines').replaceChildren(make('p', 'none', SILENCE));
  chat.show();
  placeChat();
  $('lines').scrollTop = $('lines').scrollHeight;
  // On a phone this would bring the keyboard up before anything is read.
  if (matchMedia('(pointer: fine)').matches) $('words').focus();
  showUnread();
}

function speak(text, typed = null) {
  if (send({ type: 'say', text })) asked.push(typed);
  else note(NOT_CONNECTED);
}

/** Spaces and signs that cannot be seen: the server does not answer a line of nothing else. */
const NOTHING = /^[\s\p{Cc}\u200b\u200d\u202a-\u202e\u2060-\u2069\ufe0f]*$/u;

function speakTyped() {
  const words = $('words').value;
  if (NOTHING.test(words)) $('words').value = '';
  else if (!asked.some((typed) => typed !== null)) speak(words.trim(), words);
}

// --- Motion

/** Flies `picture` from one place to another over everything else. */
function fly(picture, from, to, delay = 0) {
  const flying = make('div', 'flying', picture);
  Object.assign(flying.style, { width: `${to.width}px`, height: `${to.height}px` });
  document.body.append(flying);
  const at = ({ x, y, width }) => `translate(${x}px, ${y}px) scale(${width / to.width})`;
  flying.animate(
    [{ transform: at(from), transformOrigin: '0 0' }, { transform: at(to), transformOrigin: '0 0' }],
    { duration: 300, delay, easing: 'cubic-bezier(0.2, 0.7, 0.3, 1)', fill: 'both' },
  ).finished.finally(() => flying.remove());
}

/** The middle of `rect`, as a place for a small card. */
const small = ({ x, y, width, height }) => ({ x: x + width / 2 - 12, y: y + height / 2 - 18, width: 24, height: 36 });

/** Shows what happened since the last picture; `played` is where the own card was. */
function animate(played, turned) {
  if (still.matches) return;
  if (turned) {
    // The new cloth comes to rest from an eighth of a turn behind.
    $('cloth').firstElementChild.animate(
      [{ rotate: view.clockwise ? '-45deg' : '45deg' }, { rotate: '0deg' }], { duration: 400, easing: 'ease-in-out' });
  }
  const deck = $('deck').getBoundingClientRect();
  for (const event of view.events) {
    const chip = chips.get(event.player)?.getBoundingClientRect();
    if (event.what === 'played' && event.card === view.top.id) {
      const top = $('pile').lastElementChild;
      const to = $('pile').getBoundingClientRect();
      const from = event.player === view.you ? played : chip && small(chip);
      if (!from) continue;
      top.animate(
        [{ transform: `translate(${from.x - to.x}px, ${from.y - to.y}px) scale(${from.width / to.width})`, transformOrigin: '0 0' },
          { transform: 'none', transformOrigin: '0 0' }],
        { duration: 300, easing: 'cubic-bezier(0.2, 0.7, 0.3, 1)' },
      );
    } else if (event.what === 'drew' && event.player !== view.you && chip) {
      for (let card = 0; card < Math.min(event.count, 4); card += 1) fly(back(), deck, small(chip), card * 90);
    }
  }
}

// --- What the server says

function show(next) {
  const before = view;
  const goesOn = before?.stage === 'playing' && next.stage === 'playing' && before.round === next.round;
  const news = !before || before.moment !== next.moment || before.round !== next.round;
  const wasOwn = goesOn && isOwnTurn();
  const lastPlayed = next.events.findLast((event) => event.what === 'played' && event.player === next.you);
  const played = goesOn && lastPlayed ? held.get(lastPlayed.card)?.getBoundingClientRect() : undefined;

  view = next;
  if (before?.step !== next.step) movedIn = null;
  if (before?.step !== next.step || before?.round !== next.round) hits.clear();
  if (news) noteHits(next.events);
  if (before?.stage !== next.stage) $('help').close();
  if (before && before.round !== next.round) $('past').close();
  if (news && $('past').open) askPast();
  guardClosing(next.stage === 'playing' && next.playing);
  if (next.stage !== 'playing') {
    held.clear();
    chips.clear();
    $('hand').replaceChildren();
    $('pile').replaceChildren();
    delete $('pile').dataset.card;
    $('colors').close();
    $('leaving').close();
    if (next.stage === 'waiting') showLobby();
    else showResult();
    placeChat();
    return;
  }

  deadline = performance.now() + next.left_ms;
  screen('table');
  showPlayers();
  showMiddle();
  showPanel();
  showHand();
  showClock();
  if (news) showNews();
  placeChat();
  if (news && goesOn) animate(played, before.clockwise !== next.clockwise);
  const done = news && next.events.some((event) => event.what === 'finished' && event.player === next.you);
  if (done || (isOwnTurn() && !wasOwn)) buzz('turn');
  if (!isOwnTurn()) $('colors').close();
  if (!next.playing) $('leaving').close();
}

function hear(message) {
  switch (message.type) {
    case 'table':
      show(message);
      break;
    case 'chat':
      hearChat(message);
      // An answer that was on its way when the connection was lost does not come any more.
      if (message.all && $('past').open) askPast();
      break;
    case 'history':
      showPast(message);
      break;
    case 'nope':
      if (message.reason === 'too_fast') {
        asked.shift();
        note(NOPE.too_fast);
        break;
      }
      movedIn = null;
      if (view?.stage === 'waiting') showRules();
      hint(NOPE[message.reason]);
      break;
    case 'wait':
      notice('wait');
      break;
    case 'refused':
      over(message.reason);
      break;
    case 'closed':
    case 'replaced':
      over(message.type);
      break;
  }
}

function over(kind) {
  guardClosing(false);
  $('offline').hidden = true;
  for (const dialog of ['colors', 'leaving', 'help', 'past']) $(dialog).close();
  notice(kind);
}

// --- What the person does

function say(message) {
  const said = send(message);
  if (!said) hint(NOT_CONNECTED);
  return said;
}

/** Makes a move of this turn, once. */
function move(message) {
  // With two players the turn may come back before a double tap is over.
  if (movedIn === view.step || isDoubleTap()) return;
  if (say({ ...message, step: view.step })) {
    movedIn = view.step;
    actedAt = performance.now();
    buzz('move');
  }
}

let wild = null;

function tap(id) {
  const card = view.hand.find((one) => one.id === id);
  if (!card || isDoubleTap()) return;
  if (!isOwnTurn()) {
    hint(NOPE.not_your_turn);
  } else if (!card.playable) {
    hint(view.owed ? `${owing(view)}.` : view.drawn !== null ? NOPE.only_the_drawn_card
      : card.face === 'wild4' ? WILD4_WAITS : NOPE.does_not_fit);
  } else if (card.color === null) {
    wild = id;
    actedAt = performance.now();
    $('colors').returnValue = '';
    $('colors').showModal();
  } else {
    move({ type: 'play', card: id, color: null });
  }
}

/** Closes a dialog by a tap beside it where the browser does not do it itself. */
function dismissable(dialog) {
  if ('closedBy' in HTMLDialogElement.prototype) return;
  dialog.addEventListener('click', ({ clientX: x, clientY: y, detail }) => {
    const { left, right, top, bottom } = dialog.getBoundingClientRect();
    if (detail && !isDoubleTap() && (x < left || x > right || y < top || y > bottom)) dialog.close();
  });
}

function listen() {
  const on = (id, act) => $(id).addEventListener('click', act);
  on('notice-close', () => telegram.close());
  on('start', () => say({ type: 'start' }));
  on('sit', () => say({ type: 'sit' }));
  on('join', () => say({ type: 'sit' }));
  on('again', () => say({ type: 'sit' }));
  on('stand', () => say({ type: 'leave' }));
  on('deck', () => move({ type: 'draw' }));
  on('pass', () => move({ type: 'pass' }));
  on('uno', () => say({ type: 'uno' }));
  on('catch', () => view.catch !== null && say({ type: 'catch', player: view.catch }));
  on('leave', () => {
    $('leaving').returnValue = '';
    $('leaving').showModal();
  });

  $('petals').append(...COLORS.map((color) => {
    const button = make('button', `paper-${color}`, mark(color), colorName(color));
    button.value = color;
    return button;
  }));
  $('help-marks').append(...COLORS.map((color) =>
    make('li', '', make('span', `paper-${color}`, mark(color)), `${MARK[color]}: ${colorName(color)}`)));
  for (const button of document.querySelectorAll('[data-help]')) {
    button.addEventListener('click', () => {
      showHelp();
      $('help').showModal();
    });
  }
  for (const button of document.querySelectorAll('[data-past]')) {
    button.addEventListener('click', () => {
      $('moves').replaceChildren(make('li', 'none', PAST.asking));
      $('past').showModal();
      askPast();
    });
  }
  for (const button of document.querySelectorAll('[data-chat]')) button.addEventListener('click', toggleChat);
  $('chat').addEventListener('close', showUnread);
  $('chat').addEventListener('keydown', ({ key }) => key === 'Escape' && $('chat').close());
  $('say').addEventListener('submit', (event) => {
    event.preventDefault();
    speakTyped();
  });
  $('quick').append(...QUICK.map((text) => {
    const button = make('button', '', text);
    button.type = 'button';
    button.addEventListener('click', () => speak(text));
    return button;
  }));
  // Sending leaves the field its focus, so that a phone's keyboard stays where it is.
  $('chat').addEventListener('mousedown', (event) => event.target.closest('button') && event.preventDefault());
  $('floating').checked = recall('uno-floating') !== 'off';
  $('floating').addEventListener('change', ({ target }) => remember('uno-floating', target.checked ? 'on' : 'off'));
  for (const target of [window, window.visualViewport]) target?.addEventListener('resize', placeChat);
  for (const target of [window, window.visualViewport]) target?.addEventListener('scroll', placeChat, { passive: true });
  $('rules').addEventListener('change', () => {
    const { stack, to_last: toLast } = $('rules').elements;
    if (!say({ type: 'rules', stack: stack.value, to_last: toLast.value === 'true' })) showRules();
  });
  // The dialog opens under a finger that may still be tapping.
  for (const [id, event] of [['petals', 'click'], ['colors', 'cancel']]) {
    $(id).addEventListener(event, (early) => isDoubleTap() && early.preventDefault());
  }
  $('colors').addEventListener('close', ({ target }) => {
    if (COLORS.includes(target.returnValue)) move({ type: 'play', card: wild, color: target.returnValue });
    target.returnValue = '';
  });
  $('leaving').addEventListener('close', ({ target }) => {
    if (target.returnValue === 'leave') say({ type: 'leave' });
    target.returnValue = '';
  });
  dismissable($('colors'));
  dismissable($('leaving'));
  dismissable($('help'));
  dismissable($('past'));
  const resized = new ResizeObserver(() => {
    if (view?.stage !== 'playing') return;
    seatPlayers();
    layHand();
    placeChat();
  });
  resized.observe($('table'));
}

function begin() {
  for (const place of document.querySelectorAll('[data-doily]')) place.append(doily(null));
  $('deck').append(back());
  const initData = telegram?.initData;
  if (!initData) {
    notice('outside');
    return;
  }
  dress();
  listen();
  const code = new URLSearchParams(initData).get('start_param');
  if (!code) {
    notice('unknown_table');
    return;
  }
  send = connect({ code, initData }, hear, (connected) => {
    $('offline').hidden = connected;
    // A move may have been lost on the way; one that was not has changed the step.
    movedIn = null;
  });
}

begin();
