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
};
export const WILD4_WAITS = '«+4» можна класти, лише коли немає карт цього кольору.';
export const NOT_CONNECTED = 'Немає звʼязку. Спробуйте ще раз за мить.';

/**
 * What happened, as lines of text and names: a name is given as `{ id }`.
 * What everybody sees anyway, such as a card that was played, is left out.
 */
export function news(events, you) {
  const lines = [];
  for (const event of events) {
    const own = event.player === you;
    const who = own ? 'Ви' : { id: event.player };
    switch (event.what) {
      case 'played':
        if (event.wild) lines.push([who, own ? ' обираєте ' : ' обирає ', COLOR[event.color]]);
        break;
      case 'drew':
        lines.push([who, own ? ' берете ' : ' бере ', event.count === 1 ? 'карту' : cards(event.count)]);
        break;
      case 'skipped':
        lines.push([who, own ? ' пропускаєте хід' : ' пропускає хід']);
        break;
      case 'reversed':
        lines.push(['Хід іде в інший бік']);
        break;
      case 'called':
        lines.push([who, own ? ' кажете «УНО!»' : ' каже «УНО!»']);
        break;
      case 'caught':
        lines.push(['Спіймано без «УНО!»']);
        break;
      case 'reshuffled':
        lines.push(['Колоду перемішано']);
        break;
      case 'timed_out':
        lines.push(['Час вийшов']);
        break;
      case 'out':
        lines.push([who, own ? ' виходите з гри' : ' виходить із гри']);
        break;
    }
  }
  return lines;
}
