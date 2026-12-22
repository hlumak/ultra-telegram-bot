// The cards and the doily, cut out of paper.

import { COLORS } from './text.js';

const SVG = 'http://www.w3.org/2000/svg';

export function svg(name, attributes = {}, ...children) {
  const element = document.createElementNS(SVG, name);
  for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
  element.append(...children);
  return element;
}

const use = (id, x, y, size) =>
  svg('use', { href: `#${id}`, x: x - size / 2, y: y - size / 2, width: size, height: size });

/** The edge of a card's coloured paper: scallops all the way round. */
const LACE = (() => {
  const [left, top, right, bottom, step] = [7, 7, 93, 143, 8.6];
  const [across, down] = [Math.round((right - left) / step), Math.round((bottom - top) / step)];
  const [dx, dy] = [(right - left) / across, (bottom - top) / down];
  const arcs = (count, x, y) => ` a${step / 2} ${step / 2} 0 0 1 ${x} ${y}`.repeat(count);
  return `M${left} ${top}${arcs(across, dx, 0)}${arcs(down, 0, dy)}${arcs(across, -dx, 0)}${arcs(down, 0, -dy)}z`;
})();

const text = (value, x, y, size, className) =>
  Object.assign(svg('text', { x, y, 'font-size': size, class: className }), { textContent: value });

/** Four petals, one of each colour, for the cards that choose it. */
function flower(x, y, size) {
  const petals = COLORS.map((color, place) => {
    const turn = place * 90 + 45;
    return svg('g', { class: `paper-${color}`, transform: `rotate(${turn})` },
      svg('path', { class: 'colored', d: 'M0 -2C-17 -14 -15 -38 0 -44C15 -38 17 -14 0 -2z' }),
      svg('g', { transform: `translate(0 -25) rotate(${-turn})` }, use(`mark-${color}`, 0, 0, 15)));
  });
  return svg('g', { transform: `translate(${x} ${y}) scale(${size / 88})` }, ...petals);
}

/** The picture of a card, face up. A wild one is painted in the colour it was `chosen` to be. */
export function face({ color, face: value }, chosen = null) {
  const painted = color === null ? chosen : null;
  const picture = svg('svg', {
    viewBox: '0 0 100 150', class: `face paper-${color ?? painted ?? 'wild'}`, 'aria-hidden': 'true', focusable: 'false',
  }, svg('rect', { class: 'paper', width: 100, height: 150, rx: 10 }), svg('path', { class: 'colored', d: LACE }));

  const corner = { draw2: '+2', wild4: '+4' }[value] ?? (/^\d$/.test(value) ? value : null);
  if (corner) picture.append(text(corner, 15, 39, corner.length > 1 ? 23 : 28, 'corner'));
  if (value === 'skip' || value === 'reverse') picture.append(use(`sign-${value}`, 27, 29, 23));
  if (color) picture.append(use(`mark-${color}`, 27, 57, 22));
  // That it was a wild one stays to be seen, on paper of its own: a petal has the chosen colour too.
  if (painted) picture.append(svg('circle', { class: 'paper', cx: 79, cy: 129, r: 15 }), flower(79, 129, 27));

  switch (value) {
    case 'skip':
    case 'reverse':
      picture.append(use(`sign-${value}`, 58, 101, 56));
      break;
    case 'wild':
      picture.append(painted ? use(`mark-${painted}`, 50, 72, 66) : flower(50, 75, 78));
      break;
    case 'wild4':
      picture.append(painted ? use(`mark-${painted}`, 50, 82, 58) : flower(50, 91, 74));
      break;
    default:
      picture.append(text(corner, 56, 124, corner.length > 1 ? 46 : 68, 'middle'));
  }
  return picture;
}

/** The picture of a card, face down. */
export function back() {
  const cut = [0, 45, 90, 135, 180, 225, 270, 315].map((turn) =>
    svg('path', { transform: `translate(50 75) rotate(${turn})`, d: 'M0 -9C-9 -17 -8 -28 0 -33C8 -28 9 -17 0 -9z' }));
  const corners = [[22, 25], [78, 25], [22, 125], [78, 125]].map(([cx, cy]) => svg('circle', { cx, cy, r: 6 }));
  return svg('svg', { viewBox: '0 0 100 150', class: 'face paper-back', 'aria-hidden': 'true', focusable: 'false' },
    svg('rect', { class: 'paper', width: 100, height: 150, rx: 10 }),
    svg('path', { class: 'colored', d: LACE }),
    svg('g', { class: 'cut' }, svg('circle', { cx: 50, cy: 75, r: 5 }), ...cut, ...corners));
}

let doilies = 0;

/**
 * A paper doily with the marks of `color` cut out of it, or of all four
 * colours in turn. With `way` 1 or -1 it has arrows for the direction of play:
 * glued on, since a hole would be too dark on red, green and blue.
 */
export function doily(color, way = 0) {
  const around = (count, make, shift = 0) =>
    Array.from({ length: count }, (_, place) =>
      svg('g', { transform: `rotate(${((place + shift) * 360) / count})` }, make(place)));

  const scallops = around(16, () => svg('circle', { cx: 0, cy: -86, r: 17.5 }));
  const holes = [
    ...around(16, () => svg('circle', { cx: 0, cy: -91, r: 5 })),
    ...around(8, (place) => use(`mark-${color ?? COLORS[place % 4]}`, 0, -66, 22), 0.5),
    ...around(way ? 4 : 8, () => svg('path', { d: 'M0 -76L6 -65L0 -54L-6 -65z' })),
    ...around(24, () => svg('path', { d: 'M0 -48L2.600 -42L0 -36L-2.600 -42z' })),
  ];

  const arrows = way ? around(4, () =>
    svg('path', { transform: `translate(0 -72) scale(${way} 1)`, d: 'M-12 -13L1 -13L12 0L1 13L-12 13L-2 0z' }), 0.5) : [];

  const id = `doily-${(doilies += 1)}`;
  return svg('svg', { viewBox: '-104 -104 208 208', class: `doily paper-${color ?? 'white'}`, 'aria-hidden': 'true', focusable: 'false' },
    svg('mask', { id, x: -104, y: -104, width: 208, height: 208, maskUnits: 'userSpaceOnUse' },
      svg('g', { fill: '#fff' }, svg('circle', { r: 88 }), ...scallops),
      svg('g', { fill: '#000', color: '#000' }, ...holes)),
    svg('rect', { class: 'colored', x: -104, y: -104, width: 208, height: 208, mask: `url(#${id})` }),
    svg('g', { class: 'arrows' }, ...arrows));
}
