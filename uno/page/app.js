// The page: shows how the table stands and says what the person does.

import { back, doily, face, svg } from './cards.js';
import { connect } from './net.js';
import {
  COLORS, MARK, NOPE, NOTICE, NOT_CONNECTED, WILD4_WAITS, cardName, cards, colorName, help, medal, news, owing,
} from './text.js';

const TURN_MS = 60_000;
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
  else telegram.HapticFeedback.impactOccurred('light');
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

const mark = (color) =>
  svg('svg', { viewBox: '0 0 24 24', 'aria-hidden': 'true' }, svg('use', { href: `#mark-${color}` }));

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
    count.append(make('span', 'unseen', ' ', player.out ? 'поза грою' : player.place ? 'місце' : 'карт у руці'));
    chip.replaceChildren(name, count);
    if (!player.here && !player.out && !player.place) chip.append(make('span', 'afk', make('span', 'unseen', 'не на звʼязку')));
    if (player.called && player.cards === 1) chip.append(make('span', 'said', 'УНО!'));
    return chip;
  }));
  for (const id of chips.keys()) if (!order.some((player) => player.id === id)) chips.delete(id);
  seatPlayers();
}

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
    pile.replaceChildren(...[pile.lastElementChild].filter(Boolean), face(view.top));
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
  const role = place ? `Ваше місце: ${medal(place).replace('.', '')}. Ходить ` : view.playing ? 'Ходить ' : 'Ви дивитеся. Ходить ';
  if (own) turn.textContent = view.owed ? `Вам +${view.owed}` : 'Ваш хід';
  else turn.replaceChildren(role, named(nameOf(view.turn)));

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
    make('p', own ? 'own' : '', ...parts.map((part) => (part.id === undefined ? part : named(nameOf(part.id)))))));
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
function animate(played) {
  if (still.matches) return;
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
  if (before?.stage !== next.stage) $('help').close();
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
  if (news && goesOn) animate(played);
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
    case 'nope':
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
  for (const dialog of ['colors', 'leaving', 'help']) $(dialog).close();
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
  const resized = new ResizeObserver(() => {
    if (view?.stage !== 'playing') return;
    seatPlayers();
    layHand();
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
