// The connection to the table. It comes back by itself, with the key the
// server gave, so neither a tunnel nor a locked phone costs anybody the game.

const DELAYS = [1, 2, 4, 8, 15];
/** After being hidden this long the connection may be dead without knowing it. */
const MAY_BE_DEAD = 5000;
/** The server answers everything it is told, so a longer silence is a dead connection. */
const ANSWER_WITHIN = 5000;

/**
 * @param {{ code: string, initData: string }} pass what lets the person in
 * @param {(message: object) => void} hear gets everything the server says but `welcome`
 * @param {(connected: boolean) => void} changed hears of the connection lost and found
 */
export function connect({ code, initData }, hear, changed) {
  let socket = null;
  let key = null;
  let welcome = false;
  let failures = 0;
  let timer = 0;
  let unanswered = 0;
  let over = false;
  let hiddenAt = null;

  function open() {
    clearTimeout(timer);
    drop();
    const own = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`);
    socket = own;
    own.onopen = () => {
      const hello = key ? { type: 'back', code, key } : { type: 'enter', code, init_data: initData };
      own.send(JSON.stringify(hello));
    };
    own.onmessage = ({ data }) => {
      if (own !== socket) return;
      answered();
      take(JSON.parse(data));
    };
    own.onclose = () => own === socket && lost();
  }

  function take(message) {
    switch (message.type) {
      case 'welcome':
        ({ key } = message);
        welcome = true;
        failures = 0;
        changed(true);
        return;
      case 'refused':
        if (key) {
          // The server forgot the key: come in through the front door.
          key = null;
          open();
          return;
        }
        end();
        break;
      case 'closed':
      case 'replaced':
        end();
        break;
    }
    hear(message);
  }

  function answered() {
    clearTimeout(unanswered);
    unanswered = 0;
  }

  function lost() {
    answered();
    socket = null;
    if (welcome) changed(false);
    welcome = false;
    const delay = DELAYS[Math.min(failures, DELAYS.length - 1)];
    failures += 1;
    timer = setTimeout(open, delay * 1000);
  }

  function drop() {
    answered();
    const old = socket;
    socket = null;
    welcome = false;
    old?.close();
  }

  function end() {
    over = true;
    clearTimeout(timer);
    drop();
  }

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      hiddenAt = Date.now();
    } else if (!over && (!socket || Date.now() - hiddenAt > MAY_BE_DEAD)) {
      open();
    }
  });
  window.addEventListener('online', () => over || open());
  open();

  /** Sends a move. Returns whether there was a connection to send it over. */
  return (message) => {
    if (!welcome || socket?.readyState !== WebSocket.OPEN) return false;
    socket.send(JSON.stringify(message));
    unanswered ||= setTimeout(() => {
      changed(false);
      open();
    }, ANSWER_WITHIN);
    return true;
  };
}
