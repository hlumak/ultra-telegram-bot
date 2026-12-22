// Everything the page says that depends on what is going on.

export const COLORS = ['red', 'yellow', 'green', 'blue'];

const COLOR = { red: 'червоний', yellow: 'жовтий', green: 'зелений', blue: 'синій' };
const CARD_OF = { red: 'червона', yellow: 'жовта', green: 'зелена', blue: 'синя' };
const FACE = {
  skip: 'пропуск ходу',
  reverse: 'хід в інший бік',
  draw2: 'плюс дві карти',
  wild: 'вибір кольору',
  wild4: 'вибір кольору і плюс чотири карти',
};

export const colorName = (color) => COLOR[color];
export const cardName = ({ color, face }) =>
  [CARD_OF[color], FACE[face] ?? face].filter(Boolean).join(', ');

/** "3 карти" */
export function cards(count) {
  const [ten, hundred] = [count % 10, count % 100];
  const few = ten >= 2 && ten <= 4 && (hundred < 12 || hundred > 14);
  const word = ten === 1 && hundred !== 11 ? 'карта' : few ? 'карти' : 'карт';
  return `${count} ${word}`;
}

/** Why the page shows no game: a title and what to do about it. */
export const NOTICE = {
  loading: ['УНО', 'Сідаємо за стіл…'],
  wait: ['УНО', 'Бот саме прокидається. Ще хвилинку…'],
  outside: ['Ця гра живе в Telegram', 'Напишіть /uno в групі, де є бот, і натисніть кнопку під його повідомленням.'],
  expired: ['Посилання застаріло', 'Закрийте гру й відкрийте її ще раз кнопкою в групі.'],
  unknown_table: ['Цей стіл уже прибрали', 'Напишіть /uno в групі, щоб зібрати новий, або відкрийте свіжішу гру.'],
  not_a_member: ['Це гра іншої групи', 'За стіл сідають лише її учасники.'],
  not_served: ['Бот не працює в цій групі', 'Його власник має дозволити її.'],
  closed: ['Стіл прибрали', 'Напишіть /uno в групі, щоб зібрати новий.'],
  replaced: ['Ви відкрили гру деінде', 'Продовжуйте там, а це вікно можна закрити.'],
};

/** Why a move was not taken. What is not here needs no words: it came too late. */
export const NOPE = {
  not_your_start: 'Цю гру починає хтось інший.',
  too_few: 'Для гри треба щонайменше двоє.',
  full: 'За столом уже десятеро. Можна дивитися.',
  not_your_turn: 'Зараз не ваш хід.',
  does_not_fit: 'Ця карта не підходить.',
  only_the_drawn_card: 'Після добору можна зіграти лише взяту карту.',
  already_drew: 'Карту вже взято.',
  too_soon: 'Ще мить: дайте шанс згадати.',
  nobody_to_catch: 'Запізно: уже не спіймати.',
  cannot_join: 'У цю гру вже не сісти. Дочекайтеся наступної.',
  too_fast: 'Не так швидко: зачекайте кілька секунд.',
};
export const WILD4_WAITS = '«+4» можна класти, лише коли немає карт цього кольору.';
export const NOT_CONNECTED = 'Немає звʼязку. Спробуйте ще раз за мить.';

/** "🥇", or "4." for those a medal is not for. */
export const medal = (place) => ({ 1: '🥇', 2: '🥈', 3: '🥉' })[place] ?? `${place}.`;

export const MARK = { red: 'калина', yellow: 'сонце', green: 'листок', blue: 'хвиля' };

/** What goes on top of `face` when the cards may be passed on. */
const answer = (stack, face) => (stack === 'twos' ? '+2' : face === 'draw2' ? '+2, +4' : '+4');

export const PAST = { empty: 'Ще ніхто не ходив.', asking: 'Гортаємо назад…' };
/** What one says when there is no time to type. */
export const QUICK = ['😂', '🔥', '😭', '👏', 'Ходи вже!', 'Оце так!', 'Ще партію?'];
export const SILENCE = 'Тут поки тихо. Напишіть щось першими!';

/** What to do about the cards one is about to take. */
export const owing = ({ owed, rules, top }) => `Кладіть ${answer(rules.stack, top.face)} або беріть ${cards(owed)}`;

/** The rules a game is played by, a few words each. */
export const help = ({ stack, to_last: toLast }) => [
  'Кладіть карту того самого кольору, числа чи знака. Немає такої, то беріть одну з колоди.',
  {
    never: 'Після +2 і +4 наступний одразу бере карти й пропускає хід.',
    twos: 'На +2 можна покласти свою +2: наступному буде вже +4, потім +6. Хто не відповів, бере все й пропускає хід. А на карту +4 відповісти не можна.',
    any: 'На +2 можна покласти +2 або +4, а на +4 лише +4. Карти додаються: хто не відповів, бере все й пропускає хід.',
  }[stack],
  stack === 'any'
    ? '+4 кладуть, лише коли немає карт потрібного кольору. У відповідь на +2 чи +4 її можна класти завжди.'
    : '+4 кладуть, лише коли немає карт потрібного кольору.',
  'Лишається одна карта? Тисніть «УНО!». Хто забув, того можуть спіймати аж до наступного ходу цього гравця, і це ще дві карти.',
  toLast
    ? 'Хто позбувся карт, займає місце й дивиться. Решта грає, доки з картами не лишиться хтось один.'
    : 'Гра закінчується, щойно хтось позбувся всіх карт.',
  'Хто спізнився, може сісти за стіл, доки ніхто не закінчив.',
];

/**
 * What happened, as lines of `parts`: texts, names given as `{ id }` and
 * colours given as `{ color }`. A line that is about the person themself is
 * their `own`. A card that was played is seen by everybody and left out,
 * unless this is the `whole` story: there it is the `card` of a line.
 */
export function news(events, you, whole = false) {
  const lines = [];
  let before = null;
  /** Who has sat down and gets their first cards next. */
  const came = new Set();
  for (const event of events) {
    const own = event.player === you;
    const who = own ? 'Ви' : { id: event.player };
    const tell = (...parts) => lines.push({ own, parts });
    const follows = (what) => before?.what === what && before.player === event.player;
    switch (event.what) {
      case 'played':
        if (whole) {
          const { card, color } = event;
          const chosen = [own ? ' обираєте ' : ' обирає ', { color }];
          const parts = card.color ? [': ', cardName(card)] : card.face === 'wild4' ? [': +4,', ...chosen] : chosen;
          lines.push({ own, card, color, parts: [who, ...parts] });
          break;
        }
        if (event.wild) tell(who, own ? ' обираєте ' : ' обирає ', { color: event.color });
        if (event.passed) tell(who, own ? ' переводите: уже +' : ' переводить: уже +', String(event.passed));
        break;
      case 'drew':
        // Everybody begins with the same number of cards, so theirs are no news.
        if (!came.delete(event.player)) tell(who, own ? ' берете ' : ' бере ', event.count === 1 ? 'карту' : cards(event.count));
        break;
      case 'skipped':
        if (follows('drew')) lines.at(-1).parts.push(own ? ' і пропускаєте хід' : ' і пропускає хід');
        else tell(who, own ? ' пропускаєте хід' : ' пропускає хід');
        break;
      case 'reversed':
        tell('Хід іде в інший бік');
        break;
      case 'called':
        tell(who, own ? ' кажете «УНО!»' : ' каже «УНО!»');
        break;
      case 'caught':
        if (own) tell('Вас спіймано без «УНО!»');
        else tell('Без «УНО!» спіймано: ', who);
        break;
      case 'reshuffled':
        tell('Колоду перемішано');
        break;
      case 'timed_out':
        if (own) tell('Ваш час вийшов');
        else tell('Час вийшов: ', who);
        break;
      case 'out':
        tell(who, own ? ' виходите з гри' : ' виходить із гри');
        break;
      case 'finished':
        tell(...(own ? ['У вас '] : [who, ': ']), event.place > 3 ? `${event.place}-те` : medal(event.place), ' місце');
        break;
      case 'joined':
        came.add(event.player);
        tell(who, own ? ' сідаєте за стіл' : ' сідає за стіл');
        break;
    }
    before = event;
  }
  return lines;
}
