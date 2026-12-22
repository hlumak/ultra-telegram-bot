//! One table, from the first person who sits down to the last round: who
//! sits there, whose time is running out and what each person may see.
//!
//! Nothing here waits or sends. Whoever keeps the table passes the time in,
//! calls [`Table::tick`] when [`Table::wake_at`] comes, and shows everybody
//! their [`View`] after a change.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use fastrand::Rng;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uno_link::{Place, Stage as Reported, TableReport, same_secret};

use crate::cards::{Card, Color, Face};
use crate::rules::{self, Event, FEWEST_PLAYERS, Game, MOST_PLAYERS, Move, Rules};

/// How long a player may think.
pub const TURN: Duration = Duration::from_secs(60);
/// How long whoever forgot "УНО!" has to remember it before others may catch them.
pub const HEAD_START: Duration = Duration::from_secs(2);
/// How long a seat waits for somebody whose page is closed.
pub const SEAT_KEPT: Duration = Duration::from_secs(30);
/// How long a table waits for its game to start.
pub const LOBBY_OPEN: Duration = Duration::from_mins(30);
/// How long a finished table can be played again.
pub const RESULT_KEPT: Duration = Duration::from_hours(1);
/// How many events of a game are kept: more than nearly any game has.
const HISTORY_KEPT: usize = 600;

#[derive(Debug, Serialize, Deserialize)]
pub struct Table {
    code: String,
    /// Who starts the game: whoever asked for the table, or for another round.
    host: Option<u64>,
    round: u32,
    /// What the next game is played by.
    #[serde(default)]
    rules: Rules,
    /// Everybody who came in, players and watchers.
    people: BTreeMap<u64, Person>,
    stage: Stage,
    closed: bool,
    /// Grows with every card played, drawn or passed: a move made in an
    /// earlier step comes too late.
    step: u64,
    /// How the last game ended.
    places: Vec<Placed>,
    /// How many times something has happened.
    moment: u64,
    /// What has happened in the last game, or in the one that is on.
    #[serde(default)]
    history: VecDeque<Event>,

    /// What happened last.
    #[serde(skip)]
    events: Vec<Event>,
    /// How many pages each person has open.
    #[serde(skip)]
    here: HashMap<u64, u32>,
    /// Since when those who hold a seat have no page open.
    #[serde(skip)]
    away: HashMap<u64, Instant>,
    /// When the turn, the lobby or the result ends.
    #[serde(skip)]
    ends_at: Option<Instant>,
    /// Until when those who have just forgotten "УНО!" cannot be caught yet.
    #[serde(skip)]
    head_starts: HashMap<u64, Instant>,
    #[serde(skip, default = "random")]
    rng: Rng,
}

#[derive(Debug, Serialize, Deserialize)]
struct Person {
    name: String,
    /// What their page comes back with.
    key: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
enum Stage {
    Waiting { seats: Vec<u64> },
    Playing { game: Game },
    Finished,
}

/// What has happened in a game, the oldest first.
#[derive(Debug, Serialize)]
pub struct History {
    round: u32,
    entries: Vec<Entry>,
}

/// An event with its card face up: a page knows no card by its number.
#[derive(Debug, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
enum Entry {
    Played {
        player: u64,
        card: Shown,
        color: Color,
    },
    #[serde(untagged)]
    Other(Event),
}

/// How a player ended the last game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub place: u32,
    pub id: u64,
    pub name: String,
    /// `None` for a player who left the game.
    pub cards: Option<u32>,
}

/// What a page asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Choose the rules of the next game.
    Rules(Rules),
    /// Start the game.
    Start,
    /// Take a seat, in the middle of a game as well; after it, open the next round.
    Sit,
    /// Give up the seat, or leave the game for good.
    Leave,
    Play {
        step: u64,
        card: Card,
        color: Option<Color>,
    },
    Draw {
        step: u64,
    },
    Pass {
        step: u64,
    },
    Uno,
    Catch {
        player: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    /// Somebody else starts this game.
    NotYourStart,
    /// One cannot play alone.
    TooFew,
    /// All the seats are taken.
    Full,
    /// The game has started already.
    GameIsOn,
    /// There is no game to make a move in.
    NoGame,
    /// The move was made for a turn that is over.
    Late,
    /// Whoever forgot "УНО!" still has a moment to remember it.
    TooSoon,
    /// The person says too much at once.
    TooFast,
    #[serde(untagged)]
    Rules(rules::Refused),
}

/// What one person sees.
#[derive(Debug, Serialize)]
pub struct View {
    you: u64,
    round: u32,
    /// How many times something has happened, so that a page can tell news
    /// from what it has shown already.
    moment: u64,
    events: Vec<Event>,
    #[serde(flatten)]
    stage: Seen,
}

#[derive(Debug, Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
enum Seen {
    Waiting {
        seats: Vec<Seat>,
        seated: bool,
        full: bool,
        rules: Rules,
        /// Who chooses the rules and starts the game, once somebody sits here.
        starter: Option<u64>,
        may_start: bool,
        /// How the game before ended, if there was one.
        last: Vec<Placed>,
    },
    Playing(Box<Play>),
    Finished {
        places: Vec<Placed>,
    },
}

#[derive(Debug, Serialize)]
struct Seat {
    id: u64,
    name: String,
    here: bool,
}

#[derive(Debug, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the page reads each by its name"
)]
struct Play {
    step: u64,
    rules: Rules,
    players: Vec<Opponent>,
    turn: u64,
    clockwise: bool,
    top: Shown,
    color: Color,
    deck: usize,
    /// The cards whoever's turn it is takes, unless they answer.
    owed: usize,
    left_ms: u64,
    /// Whether the person plays; others only watch.
    playing: bool,
    /// Whether they may sit down in the middle of the game.
    may_join: bool,
    hand: Vec<Held>,
    /// The card just drawn, when the person decides whether to play it.
    drawn: Option<Card>,
    may_call: bool,
    /// Whom the person may catch without "УНО!": who forgot first, if several did.
    catch: Option<u64>,
}

/// A player, as everybody sees them: how many cards, not which.
#[derive(Debug, Serialize)]
struct Opponent {
    id: u64,
    name: String,
    cards: usize,
    here: bool,
    out: bool,
    /// For those who are done: which they were.
    place: Option<u32>,
    called: bool,
}

/// A card, face up.
#[derive(Debug, Serialize)]
struct Shown {
    id: Card,
    color: Option<Color>,
    face: String,
}

#[derive(Debug, Serialize)]
struct Held {
    #[serde(flatten)]
    card: Shown,
    playable: bool,
}

/// 128 random bits, as text.
///
/// # Panics
/// When the system has no random numbers to give.
fn random_key() -> String {
    let mut bits = [0; 16];
    getrandom::fill(&mut bits).expect("the system gives random numbers");
    format!("{:032x}", u128::from_be_bytes(bits))
}

/// A source of chance nobody can foresee.
fn random() -> Rng {
    Rng::with_seed(getrandom::u64().expect("the system gives random numbers"))
}

impl Table {
    /// A new table, which `host` asked for.
    #[must_use]
    pub fn open(code: String, host: Option<u64>, round: u32, now: Instant) -> Self {
        Self {
            code,
            host,
            round,
            rules: Rules::default(),
            people: BTreeMap::new(),
            stage: Stage::Waiting { seats: Vec::new() },
            closed: false,
            step: 0,
            places: Vec::new(),
            moment: 0,
            history: VecDeque::new(),
            events: Vec::new(),
            here: HashMap::new(),
            away: HashMap::new(),
            ends_at: Some(now + LOBBY_OPEN),
            head_starts: HashMap::new(),
            rng: random(),
        }
    }

    /// A table read back from disk: nobody's page is open yet, and every
    /// clock starts anew.
    #[must_use]
    pub fn restored(mut self, now: Instant) -> Self {
        let lasts = match &self.stage {
            Stage::Waiting { seats } => {
                self.away = seats.iter().map(|id| (*id, now)).collect();
                LOBBY_OPEN
            }
            Stage::Playing { game } => {
                let forgot = game.forgot().iter();
                self.head_starts = forgot.map(|id| (*id, now + HEAD_START)).collect();
                TURN
            }
            Stage::Finished => RESULT_KEPT,
        };
        self.ends_at = Some(now + lasts);
        self
    }

    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Closes the table for good.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Lets a person in and seats them, if a game is being gathered and there
    /// is room. Returns the key their page comes back with.
    pub fn enter(&mut self, id: u64, name: String, now: Instant) -> String {
        let person = self.people.entry(id).or_insert_with(|| Person {
            name: String::new(),
            key: random_key(),
        });
        person.name = name;
        let key = person.key.clone();
        // A table with no seat left lets them watch.
        if self.take_seat(id) && !self.here.contains_key(&id) {
            self.away.insert(id, now);
        }
        key
    }

    /// Whose key it is.
    #[must_use]
    pub fn who(&self, key: &str) -> Option<u64> {
        (self.people.iter())
            .find(|(_, person)| same_secret(key.as_bytes(), person.key.as_bytes()))
            .map(|(id, _)| *id)
    }

    /// A page of the person opened.
    pub fn connected(&mut self, id: u64) {
        *self.here.entry(id).or_default() += 1;
        self.away.remove(&id);
    }

    /// A page of the person closed.
    pub fn disconnected(&mut self, id: u64, now: Instant) {
        let Some(pages) = self.here.get_mut(&id) else {
            return;
        };
        *pages -= 1;
        if *pages > 0 {
            return;
        }
        self.here.remove(&id);
        if matches!(&self.stage, Stage::Waiting { seats } if seats.contains(&id)) {
            self.away.insert(id, now);
        }
    }

    /// Does what the person asks for. What is refused changes nothing.
    ///
    /// # Errors
    /// Says why it is refused.
    pub fn act(&mut self, id: u64, action: Action, now: Instant) -> Result<(), Refused> {
        match action {
            Action::Rules(rules) => self.choose(id, rules),
            Action::Start => self.start(id, now),
            Action::Sit => self.sit(id, now),
            Action::Leave => self.leave(id, now),
            Action::Play { step, card, color } => {
                self.move_in_step(id, step, Move::Play { card, color }, now)
            }
            Action::Draw { step } => self.move_in_step(id, step, Move::Draw, now),
            Action::Pass { step } => self.move_in_step(id, step, Move::Pass, now),
            Action::Uno => self.make(id, Move::Uno, now),
            Action::Catch { player } => {
                if self.head_starts.get(&player).is_some_and(|at| now < *at) {
                    return Err(Refused::TooSoon);
                }
                self.make(id, Move::Catch { player }, now)
            }
        }
    }

    /// Does what is due by `now`. Returns whether anything changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        if self.closed {
            return false;
        }
        let mut changed = false;
        if let Stage::Waiting { seats } = &mut self.stage {
            let before = seats.len();
            let away = &mut self.away;
            seats.retain(|id| away.get(id).is_none_or(|since| now < *since + SEAT_KEPT));
            away.retain(|_, since| now < *since + SEAT_KEPT);
            changed |= seats.len() != before;
        }
        let before = self.head_starts.len();
        self.head_starts.retain(|_, at| now < *at);
        changed |= self.head_starts.len() != before;
        if self.ends_at.is_some_and(|at| now >= at) {
            changed = true;
            if let Stage::Playing { game } = &mut self.stage {
                let events = game.time_out(&mut self.rng);
                self.after_move(events, true, now);
            } else {
                self.closed = true;
            }
        }
        changed
    }

    /// When [`Table::tick`] has something to do next.
    #[must_use]
    pub fn wake_at(&self) -> Option<Instant> {
        if self.closed {
            return None;
        }
        let seats = self.away.values().map(|since| *since + SEAT_KEPT);
        let catches = self.head_starts.values().copied();
        seats.chain(catches).chain(self.ends_at).min()
    }

    /// What the person `id` may see.
    #[must_use]
    pub fn view(&self, id: u64, now: Instant) -> View {
        let stage = match &self.stage {
            Stage::Waiting { seats } => {
                let seated = seats.contains(&id);
                let starter = self.starter(seats);
                Seen::Waiting {
                    seats: (seats.iter())
                        .map(|id| Seat {
                            id: *id,
                            name: self.name(*id),
                            here: self.here.contains_key(id),
                        })
                        .collect(),
                    seated,
                    full: seats.len() >= MOST_PLAYERS,
                    rules: self.rules,
                    starter,
                    may_start: starter == Some(id) && seats.len() >= FEWEST_PLAYERS,
                    last: self.places.clone(),
                }
            }
            Stage::Playing { game } => Seen::Playing(Box::new(self.play(game, id, now))),
            Stage::Finished => Seen::Finished {
                places: self.places.clone(),
            },
        };
        View {
            you: id,
            round: self.round,
            moment: self.moment,
            events: self.events.clone(),
            stage,
        }
    }

    /// What has happened in the game that is on, or in the last one. All of it
    /// was seen by everybody when it did.
    #[must_use]
    pub fn history(&self) -> History {
        History {
            round: self.round,
            entries: self.history.iter().copied().map(Entry::from).collect(),
        }
    }

    /// How the table stands, for the message in the group.
    #[must_use]
    pub fn report(&self) -> TableReport {
        let stage = match &self.stage {
            _ if self.closed => Reported::Closed,
            Stage::Waiting { seats } => Reported::Waiting {
                players: seats.iter().map(|id| self.name(*id)).collect(),
            },
            Stage::Playing { game } => Reported::Playing {
                players: (game.players().iter())
                    .map(|player| self.name(player.id))
                    .collect(),
            },
            Stage::Finished => Reported::Finished {
                places: (self.places.iter())
                    .map(|placed| Place {
                        place: placed.place,
                        name: placed.name.clone(),
                        cards: placed.cards,
                    })
                    .collect(),
            },
        };
        TableReport {
            code: self.code.clone(),
            round: self.round,
            stage,
        }
    }

    #[must_use]
    pub fn name(&self, id: u64) -> String {
        (self.people.get(&id)).map_or_else(String::new, |person| person.name.clone())
    }

    /// Who starts the game: the host, or the first at the table without them.
    fn starter(&self, seats: &[u64]) -> Option<u64> {
        (self.host.filter(|host| seats.contains(host))).or_else(|| seats.first().copied())
    }

    /// Seats the person if a game is being gathered. Returns whether they have a seat.
    fn take_seat(&mut self, id: u64) -> bool {
        let Stage::Waiting { seats } = &mut self.stage else {
            return false;
        };
        if !seats.contains(&id) && seats.len() < MOST_PLAYERS {
            seats.push(id);
        }
        seats.contains(&id)
    }

    fn sit(&mut self, id: u64, now: Instant) -> Result<(), Refused> {
        match &mut self.stage {
            Stage::Waiting { .. } => self.take_seat(id).then_some(()).ok_or(Refused::Full),
            Stage::Playing { game } if game.is_playing(id) => Err(Refused::GameIsOn),
            Stage::Playing { game } => {
                let events = game.join(id, &mut self.rng).map_err(Refused::Rules)?;
                // Whoever's turn it is goes on thinking.
                self.after_move(events, false, now);
                Ok(())
            }
            Stage::Finished => {
                self.stage = Stage::Waiting { seats: vec![id] };
                self.host = Some(id);
                self.round += 1;
                self.events.clear();
                self.ends_at = Some(now + LOBBY_OPEN);
                Ok(())
            }
        }
    }

    /// The seats, for whoever may start the game.
    fn seats_for(&self, id: u64) -> Result<&[u64], Refused> {
        let Stage::Waiting { seats } = &self.stage else {
            return Err(Refused::GameIsOn);
        };
        if self.starter(seats) != Some(id) {
            return Err(Refused::NotYourStart);
        }
        Ok(seats)
    }

    fn choose(&mut self, id: u64, rules: Rules) -> Result<(), Refused> {
        self.seats_for(id)?;
        self.rules = rules;
        Ok(())
    }

    fn start(&mut self, id: u64, now: Instant) -> Result<(), Refused> {
        let seats = self.seats_for(id)?.to_vec();
        if seats.len() < FEWEST_PLAYERS {
            return Err(Refused::TooFew);
        }
        let game = Game::deal(seats, self.rules, &mut self.rng);
        self.stage = Stage::Playing { game };
        self.away.clear();
        self.history.clear();
        self.after_move(Vec::new(), true, now);
        Ok(())
    }

    fn leave(&mut self, id: u64, now: Instant) -> Result<(), Refused> {
        if let Stage::Waiting { seats } = &mut self.stage {
            seats.retain(|seat| *seat != id);
            self.away.remove(&id);
            return Ok(());
        }
        self.make(id, Move::Leave, now)
    }

    /// Makes a move that belongs to a turn, unless that turn is over.
    fn move_in_step(
        &mut self,
        id: u64,
        step: u64,
        action: Move,
        now: Instant,
    ) -> Result<(), Refused> {
        if matches!(self.stage, Stage::Playing { .. }) && step != self.step {
            return Err(Refused::Late);
        }
        self.make(id, action, now)
    }

    fn make(&mut self, id: u64, action: Move, now: Instant) -> Result<(), Refused> {
        let Stage::Playing { game } = &mut self.stage else {
            return Err(Refused::NoGame);
        };
        let turn = game.turn();
        let events = (game.act(id, action, &mut self.rng)).map_err(Refused::Rules)?;
        let turn_is_over = match action {
            Move::Play { .. } | Move::Pass => true,
            Move::Draw => game.drawn().is_none(),
            Move::Leave => game.turn() != turn,
            Move::Uno | Move::Catch { .. } => false,
        };
        if action == Move::Draw {
            self.step += 1;
        }
        self.after_move(events, turn_is_over, now);
        Ok(())
    }

    /// Sets the clocks after something happened in the game, and ends it
    /// when somebody has won.
    fn after_move(&mut self, events: Vec<Event>, turn_is_over: bool, now: Instant) {
        self.history.extend(&events);
        let too_many = self.history.len().saturating_sub(HISTORY_KEPT);
        self.history.drain(..too_many);
        self.events = events;
        self.moment += 1;
        let Stage::Playing { game } = &self.stage else {
            return;
        };
        if turn_is_over {
            self.step += 1;
            self.ends_at = Some(now + TURN);
        }
        let forgot = game.forgot();
        self.head_starts.retain(|id, _| forgot.contains(id));
        for event in &self.events {
            // One forgets "УНО!" with the card one plays.
            if let Event::Played { player, .. } = event
                && forgot.contains(player)
            {
                self.head_starts.insert(*player, now + HEAD_START);
            }
        }
        if game.is_over() {
            self.places = (game.places().into_iter())
                .map(|(place, id, cards)| Placed {
                    place,
                    id,
                    name: self.name(id),
                    cards,
                })
                .collect();
            self.stage = Stage::Finished;
            self.ends_at = Some(now + RESULT_KEPT);
            self.head_starts.clear();
        }
    }

    /// The game, as the person `id` sees it.
    fn play(&self, game: &Game, id: u64, now: Instant) -> Play {
        let playing = game.is_playing(id);
        let playable = game.playable(id);
        let own = game.players().iter().find(|player| player.id == id);
        let left = (self.ends_at).map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
        Play {
            step: self.step,
            rules: game.rules(),
            players: (game.players().iter())
                .map(|player| Opponent {
                    id: player.id,
                    name: self.name(player.id),
                    cards: player.hand.len(),
                    here: self.here.contains_key(&player.id),
                    out: player.is_out(),
                    place: player.place(),
                    called: player.called,
                })
                .collect(),
            turn: game.turn().unwrap_or_default(),
            clockwise: game.clockwise(),
            top: Shown::from(game.top()),
            color: game.color(),
            deck: game.cards_in_deck(),
            owed: game.owed(),
            left_ms: u64::try_from(left.as_millis()).unwrap_or(u64::MAX),
            playing,
            may_join: game.may_join(id),
            hand: (own.iter().flat_map(|player| &player.hand))
                .map(|card| Held {
                    card: Shown::from(*card),
                    playable: playable.contains(card),
                })
                .collect(),
            drawn: game.drawn().filter(|_| game.turn() == Some(id)),
            may_call: game.may_call(id),
            catch: (game.forgot().iter().copied())
                .find(|forgot| playing && *forgot != id && !self.head_starts.contains_key(forgot)),
        }
    }
}

impl From<Event> for Entry {
    fn from(event: Event) -> Self {
        match event {
            Event::Played {
                player,
                card,
                color,
            } => Self::Played {
                player,
                card: Shown::from(card),
                color,
            },
            other => Self::Other(other),
        }
    }
}

impl From<Card> for Shown {
    fn from(card: Card) -> Self {
        let face = match card.face() {
            Face::Number(number) => number.to_string(),
            Face::Skip => "skip".to_owned(),
            Face::Reverse => "reverse".to_owned(),
            Face::DrawTwo => "draw2".to_owned(),
            Face::Wild => "wild".to_owned(),
            Face::WildDrawFour => "wild4".to_owned(),
        };
        Self {
            id: card,
            color: card.color(),
            face,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::time::Instant;
    use uno_link::{Place, Stage as Reported};

    use super::{Action, Refused, Stage, Table};
    use crate::rules::staged::{game, is};
    use crate::rules::{self, Event, Game, Rules, Stack};

    const ANN: u64 = 1;
    const BOB: u64 = 2;
    const CAT: u64 = 3;

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// A table asked for by Ann, with the first `count` people at it, pages open.
    fn table(count: u64, now: Instant) -> Table {
        let mut table = Table::open("code".to_owned(), Some(ANN), 1, now);
        for id in 1..=count {
            table.enter(id, name(id), now);
            table.connected(id);
        }
        table
    }

    fn name(id: u64) -> String {
        ["", "Ann", "Bob", "Cat"]
            .get(usize::try_from(id).unwrap())
            .map_or_else(|| format!("P{id}"), |name| (*name).to_owned())
    }

    /// The same table in the middle of `game`.
    fn playing(game: Game, now: Instant) -> Table {
        let mut table = table(game.players().len() as u64, now);
        table.act(ANN, Action::Start, now).unwrap();
        table.stage = Stage::Playing { game };
        table
    }

    impl Table {
        fn game(&self) -> &Game {
            match &self.stage {
                Stage::Playing { game } => game,
                other => panic!("no game: {other:?}"),
            }
        }

        fn seen(&self, id: u64, now: Instant) -> Value {
            serde_json::to_value(self.view(id, now)).unwrap()
        }

        /// The move that plays the card of `id` with this short name.
        fn card(&self, id: u64, name: &str) -> Action {
            let players = self.game().players();
            let hand = &players.iter().find(|one| one.id == id).unwrap().hand;
            Action::Play {
                step: self.step,
                card: *hand.iter().find(|card| is(**card, name)).unwrap(),
                color: None,
            }
        }
    }

    fn seats(seen: &Value) -> Vec<u64> {
        (seen["seats"].as_array().unwrap().iter())
            .map(|seat| seat["id"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn whoever_comes_in_gets_a_seat_and_a_key_of_their_own() {
        let now = Instant::now();
        let mut table = table(1, now);
        let key = table.enter(BOB, "Bob".to_owned(), now);
        assert_eq!(seats(&table.seen(ANN, now)), [ANN, BOB]);
        assert_eq!(table.who(&key), Some(BOB));
        assert_eq!(table.who("nobody's"), None);
        // Opening the page once more changes neither the key nor the seats.
        assert_eq!(table.enter(BOB, "Bobby".to_owned(), now), key);
        assert_eq!(seats(&table.seen(ANN, now)), [ANN, BOB]);
        assert_eq!(table.seen(ANN, now)["seats"][1]["name"], "Bobby");
        assert_ne!(table.enter(CAT, "Cat".to_owned(), now), key);
        assert!(key.len() >= 22, "{key}");
    }

    #[test]
    fn the_eleventh_only_watches() {
        let now = Instant::now();
        let mut table = table(11, now);
        let seen = table.seen(11, now);
        assert_eq!(seats(&seen).len(), 10);
        assert_eq!(
            (&seen["seated"], &seen["full"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(table.act(11, Action::Sit, now), Err(Refused::Full));
        table.act(BOB, Action::Leave, now).unwrap();
        table.act(11, Action::Sit, now).unwrap();
        assert_eq!(table.seen(11, now)["seated"], true);
    }

    #[test]
    fn whoever_asked_for_the_table_starts_the_game() {
        let now = Instant::now();
        let mut table = table(1, now);
        assert_eq!(table.act(ANN, Action::Start, now), Err(Refused::TooFew));
        assert_eq!(table.seen(ANN, now)["may_start"], false);
        table.enter(BOB, "Bob".to_owned(), now);
        assert_eq!(
            table.act(BOB, Action::Start, now),
            Err(Refused::NotYourStart)
        );
        assert_eq!(table.seen(BOB, now)["may_start"], false);
        assert_eq!(table.seen(BOB, now)["starter"], ANN);
        assert_eq!(table.seen(ANN, now)["may_start"], true);
        table.act(ANN, Action::Start, now).unwrap();
        assert_eq!(table.seen(BOB, now)["stage"], "playing");
        assert_eq!(table.act(ANN, Action::Start, now), Err(Refused::GameIsOn));
    }

    #[test]
    fn whoever_starts_the_game_chooses_the_rules() {
        let now = Instant::now();
        let mut table = table(2, now);
        let rules = |table: &Table| table.seen(BOB, now)["rules"].clone();
        assert_eq!(rules(&table), json!({"stack": "twos", "to_last": true}));

        let asked = json!({"type": "rules", "stack": "any", "to_last": false});
        let choose: Action = serde_json::from_value(asked).unwrap();
        assert_eq!(table.act(BOB, choose, now), Err(Refused::NotYourStart));
        table.act(ANN, choose, now).unwrap();
        assert_eq!(rules(&table), json!({"stack": "any", "to_last": false}));
        let chosen = Rules {
            stack: Stack::Any,
            to_last: false,
        };
        table.act(ANN, Action::Start, now).unwrap();
        assert_eq!(table.game().rules(), chosen);
        assert_eq!(rules(&table), json!({"stack": "any", "to_last": false}));
        assert_eq!(table.act(ANN, choose, now), Err(Refused::GameIsOn));

        // The next round begins with the same rules.
        table.act(BOB, Action::Leave, now).unwrap();
        table.act(BOB, Action::Sit, now).unwrap();
        assert_eq!(rules(&table), json!({"stack": "any", "to_last": false}));
    }

    #[test]
    fn a_table_saved_before_there_was_a_choice_gets_the_usual_rules() {
        let now = Instant::now();
        let mut saved = serde_json::to_value(table(2, now)).unwrap();
        saved.as_object_mut().unwrap().remove("rules");
        let read: Table = serde_json::from_value(saved).unwrap();
        assert_eq!(read.seen(ANN, now)["rules"]["stack"], "twos");
    }

    #[test]
    fn whoever_is_late_may_sit_down_in_the_middle_of_a_game() {
        let now = Instant::now();
        let hands: [&[&str]; 2] = [&["r1", "b1", "b2"], &["y1", "y2"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        table.enter(CAT, "Cat".to_owned(), now);
        table.connected(CAT);
        let seen = table.seen(CAT, now);
        assert_eq!(
            (&seen["playing"], &seen["may_join"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(table.seen(ANN, now)["may_join"], false);
        let card = table.card(ANN, "r1");

        table.act(CAT, Action::Sit, now + secs(20)).unwrap();
        let seen = table.seen(CAT, now + secs(20));
        assert_eq!(
            (&seen["playing"], &seen["may_join"]),
            (&json!(true), &json!(false))
        );
        assert_eq!(seen["hand"].as_array().unwrap().len(), 7);
        assert_eq!(seen["events"][0], json!({"what": "joined", "player": CAT}));
        assert_eq!(seen["left_ms"], 40_000, "Ann gets no time out of it");
        table.act(ANN, card, now + secs(20)).unwrap();
        assert_eq!(table.game().turn(), Some(BOB));
        let Reported::Playing { players } = table.report().stage else {
            panic!("the game is on");
        };
        assert!(players.contains(&"Cat".to_owned()));

        table.act(CAT, Action::Leave, now).unwrap();
        assert_eq!(
            table.act(CAT, Action::Sit, now),
            Err(Refused::Rules(rules::Refused::CannotJoin))
        );
        assert_eq!(table.act(BOB, Action::Sit, now), Err(Refused::GameIsOn));
    }

    #[test]
    fn everybody_sees_what_is_owed_and_who_is_done() {
        let now = Instant::now();
        let hands: [&[&str]; 3] = [&["r+2"], &["y+2", "y1"], &["y3", "y4"]];
        let staged = game(&hands, "r7", &[]).with(Stack::Twos, true);
        let mut table = playing(staged, now);
        assert_eq!(table.seen(ANN, now)["owed"], 0);
        table.act(ANN, table.card(ANN, "r+2"), now).unwrap();
        for id in [ANN, BOB, CAT] {
            let seen = table.seen(id, now);
            assert_eq!(
                (&seen["stage"], &seen["owed"]),
                (&json!("playing"), &json!(2))
            );
            assert_eq!(seen["players"][0]["place"], 1);
            assert_eq!(seen["players"][1]["place"], Value::Null);
        }
        assert_eq!(table.seen(ANN, now)["playing"], false);
        assert_eq!(table.seen(BOB, now)["hand"][0]["playable"], true);
        assert_eq!(table.seen(BOB, now)["hand"][1]["playable"], false);

        table
            .act(BOB, Action::Draw { step: table.step }, now)
            .unwrap();
        assert_eq!(table.game().turn(), Some(CAT));
        table.act(CAT, Action::Leave, now).unwrap();
        let places = |table: &Table| -> Vec<Option<u32>> {
            let Reported::Finished { places } = table.report().stage else {
                panic!("the game is over");
            };
            places.iter().map(|one| one.cards).collect()
        };
        assert_eq!(places(&table), [Some(0), Some(4), None]);
    }

    #[test]
    fn without_the_host_the_first_at_the_table_starts() {
        let now = Instant::now();
        let mut table = table(3, now);
        table.act(ANN, Action::Leave, now).unwrap();
        assert_eq!(
            table.act(CAT, Action::Start, now),
            Err(Refused::NotYourStart)
        );
        table.act(BOB, Action::Start, now).unwrap();
        assert_eq!(table.game().players().len(), 2);
    }

    #[test]
    fn a_seat_is_kept_for_half_a_minute() {
        let now = Instant::now();
        let mut table = table(2, now);
        table.disconnected(BOB, now);
        assert_eq!(table.seen(ANN, now)["seats"][1]["here"], false);
        assert_eq!(table.wake_at(), Some(now + secs(30)));
        assert!(!table.tick(now + secs(29)));
        // Back in time, then gone for good.
        table.connected(BOB);
        assert!(!table.tick(now + secs(31)));
        table.disconnected(BOB, now + secs(40));
        assert!(table.tick(now + secs(70)));
        assert_eq!(seats(&table.seen(ANN, now)), [ANN]);
        // Coming back, they may sit down again.
        table.connected(BOB);
        assert_eq!(table.seen(BOB, now)["seated"], false);
        table.act(BOB, Action::Sit, now).unwrap();
        assert_eq!(seats(&table.seen(ANN, now)), [ANN, BOB]);
    }

    #[test]
    fn two_connections_hold_one_seat() {
        let now = Instant::now();
        let mut table = table(2, now);
        table.enter(BOB, "Bob".to_owned(), now);
        table.connected(BOB);
        assert_eq!(seats(&table.seen(ANN, now)), [ANN, BOB]);
        table.disconnected(BOB, now);
        assert_eq!(table.seen(ANN, now)["seats"][1]["here"], true);
        assert!(!table.tick(now + secs(60)));
        assert_eq!(seats(&table.seen(ANN, now)), [ANN, BOB]);
    }

    #[test]
    fn a_table_nobody_starts_closes_in_half_an_hour() {
        let now = Instant::now();
        let mut table = table(2, now);
        assert!(!table.tick(now + secs(30 * 60 - 1)));
        assert!(table.tick(now + secs(30 * 60)));
        assert!(table.is_closed());
        assert_eq!(table.report().stage, Reported::Closed);
        assert_eq!(table.wake_at(), None);
    }

    #[test]
    fn a_second_tap_does_nothing() {
        let now = Instant::now();
        let hands: [&[&str]; 2] = [&["r1", "r2", "rs", "b1"], &["y1", "y2"]];
        let mut table = playing(game(&hands, "r7", &["g1", "g2"]), now);
        // The Skip gives Ann the turn again: only the step tells the taps apart.
        let tap = table.card(ANN, "rs");
        let other = table.card(ANN, "r1");
        table.act(ANN, tap, now).unwrap();
        assert_eq!(table.act(ANN, tap, now), Err(Refused::Late));
        assert_eq!(table.act(ANN, other, now), Err(Refused::Late));
        assert_eq!(table.game().turn(), Some(ANN));
        assert_eq!(table.game().players()[0].hand.len(), 3);

        let draw = Action::Draw { step: table.step };
        table.act(ANN, draw, now).unwrap();
        assert_eq!(table.act(ANN, draw, now), Err(Refused::Late));
        assert_eq!(table.game().players()[0].hand.len(), 4);
    }

    #[test]
    fn a_move_against_the_rules_changes_nothing() {
        let now = Instant::now();
        let mut table = playing(game(&[&["b1", "b2"], &["y1", "y2"]], "r7", &[]), now);
        let before = table.seen(ANN, now);
        assert_eq!(
            table.act(ANN, table.card(ANN, "b1"), now + secs(5)),
            Err(Refused::Rules(rules::Refused::DoesNotFit))
        );
        assert_eq!(table.seen(ANN, now), before);
        assert_eq!(
            serde_json::to_value(Refused::Rules(rules::Refused::DoesNotFit)).unwrap(),
            "does_not_fit"
        );
    }

    #[test]
    fn a_turn_lasts_a_minute() {
        let now = Instant::now();
        let mut table = playing(
            game(&[&["b1", "b2"], &["y1", "y2"]], "r7", &["r1", "g1", "g2"]),
            now,
        );
        assert_eq!(table.seen(BOB, now + secs(18))["left_ms"], 42_000);
        // A drawn card that fits does not add time.
        table
            .act(ANN, Action::Draw { step: table.step }, now + secs(50))
            .unwrap();
        assert_eq!(table.game().turn(), Some(ANN));
        assert_eq!(table.wake_at(), Some(now + secs(60)));
        assert!(!table.tick(now + secs(59)));
        let step = table.step;
        assert!(table.tick(now + secs(60)));
        assert_eq!(table.game().turn(), Some(BOB));
        assert_eq!(table.wake_at(), Some(now + secs(120)));
        // What Ann decided at the last moment comes too late.
        let late = table.act(ANN, Action::Pass { step }, now + secs(60));
        assert_eq!(late, Err(Refused::Late));
    }

    #[test]
    fn a_game_everyone_walked_away_from_ends() {
        let mut now = Instant::now();
        let mut table = table(4, now);
        table.act(ANN, Action::Start, now).unwrap();
        for id in 1..=4 {
            table.disconnected(id, now);
        }
        for _ in 0..100 {
            let Some(next) = table.wake_at() else { break };
            now = next;
            table.tick(now);
        }
        assert!(table.is_closed());
    }

    #[test]
    fn catching_has_to_wait_two_seconds() {
        let now = Instant::now();
        let hands: [&[&str]; 3] = [&["r1", "b1"], &["y1", "y2"], &["y3"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        let catch = Action::Catch { player: ANN };
        assert_eq!(table.seen(ANN, now)["may_call"], true);
        assert_eq!(table.seen(BOB, now)["catch"], Value::Null);
        assert_eq!(table.act(BOB, catch, now + secs(1)), Err(Refused::TooSoon));

        assert_eq!(table.wake_at(), Some(now + secs(2)));
        assert!(
            table.tick(now + secs(2)),
            "the others are to see the button"
        );
        let later = now + secs(2);
        assert_eq!(table.seen(BOB, later)["catch"], ANN);
        assert_eq!(table.seen(ANN, later)["catch"], Value::Null);
        assert_eq!(table.wake_at(), Some(now + secs(60)), "the turn goes on");
        table.act(CAT, catch, later).unwrap();
        assert_eq!(table.seen(BOB, later)["catch"], Value::Null);
        assert_eq!(table.game().players()[0].hand.len(), 3);
    }

    #[test]
    fn each_who_forgot_has_two_seconds_of_their_own() {
        let now = Instant::now();
        let hands: [&[&str]; 3] = [&["r1", "b1"], &["r2", "y2"], &["r3", "g3", "g4"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        let catch = |player| Action::Catch { player };
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        table
            .act(BOB, table.card(BOB, "r2"), now + secs(1))
            .unwrap();
        assert_eq!(table.wake_at(), Some(now + secs(2)), "Bob delays nothing");

        let later = now + secs(2);
        assert!(table.tick(later));
        assert_eq!(table.seen(CAT, later)["catch"], ANN);
        assert_eq!(table.seen(ANN, later)["catch"], Value::Null);
        assert_eq!(table.act(CAT, catch(BOB), later), Err(Refused::TooSoon));
        assert_eq!(table.wake_at(), Some(now + secs(3)));
        // Cat's own move takes nothing from either.
        table.act(CAT, table.card(CAT, "r3"), later).unwrap();
        assert_eq!(table.seen(CAT, later)["catch"], ANN);

        let later = now + secs(3);
        assert!(table.tick(later));
        assert_eq!(table.wake_at(), Some(now + secs(62)), "the turn goes on");
        assert_eq!(table.seen(CAT, later)["catch"], ANN, "who forgot first");
        assert_eq!(table.seen(ANN, later)["catch"], BOB);
        assert_eq!(table.seen(BOB, later)["catch"], ANN);
        assert_eq!(table.seen(ANN, later)["may_call"], true);
        table.act(CAT, catch(ANN), later).unwrap();
        assert_eq!(table.seen(CAT, later)["catch"], BOB);
        table.act(ANN, catch(BOB), later).unwrap();
        assert_eq!(table.seen(CAT, later)["catch"], Value::Null);
        let nobody = Err(Refused::Rules(rules::Refused::NobodyToCatch));
        assert_eq!(table.act(CAT, catch(BOB), later), nobody);
    }

    #[test]
    fn whoever_does_not_play_catches_nobody() {
        let now = Instant::now();
        let hands: [&[&str]; 4] = [&["r1"], &["r2", "y2"], &["r3", "g3", "g4"], &["b1", "b2"]];
        let staged = game(&hands, "r7", &[]).with(Stack::Twos, true);
        let mut table = playing(staged, now);
        table.enter(9, "Watcher".to_owned(), now);
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        table.act(BOB, table.card(BOB, "r2"), now).unwrap();
        let later = now + secs(2);
        table.tick(later);
        assert_eq!(table.seen(CAT, later)["catch"], BOB);
        for id in [ANN, 9] {
            assert_eq!(table.seen(id, later)["catch"], Value::Null);
            assert_eq!(
                table.act(id, Action::Catch { player: BOB }, later),
                Err(Refused::Rules(rules::Refused::NotPlaying))
            );
        }
    }

    #[test]
    fn after_a_restart_all_who_forgot_have_a_moment_again() {
        let now = Instant::now();
        let hands: [&[&str]; 3] = [&["r1", "b1"], &["r2", "y2"], &["y3", "g3", "g4"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        table.act(BOB, table.card(BOB, "r2"), now).unwrap();
        table.tick(now + secs(2));

        let written = serde_json::to_string(&table).unwrap();
        let read: Table = serde_json::from_str(&written).unwrap();
        let back = now + secs(500);
        let mut read = read.restored(back);
        assert_eq!(read.seen(CAT, back)["catch"], Value::Null);
        for player in [ANN, BOB] {
            let catch = Action::Catch { player };
            assert_eq!(read.act(CAT, catch, back), Err(Refused::TooSoon));
        }
        assert_eq!(read.wake_at(), Some(back + secs(2)));
        assert!(read.tick(back + secs(2)));
        assert_eq!(read.seen(CAT, back + secs(2))["catch"], ANN);
        assert_eq!(read.seen(ANN, back + secs(2))["catch"], BOB);
    }

    /// The cards named anywhere in what somebody sees.
    fn cards_in(seen: &Value, found: &mut Vec<u64>) {
        match seen {
            Value::Object(fields) => {
                if fields.contains_key("face") {
                    found.extend(fields["id"].as_u64());
                }
                for (name, value) in fields {
                    if name == "card" || name == "drawn" {
                        found.extend(value.as_u64());
                    }
                    cards_in(value, found);
                }
            }
            Value::Array(values) => values.iter().for_each(|value| cards_in(value, found)),
            _ => {}
        }
    }

    #[test]
    fn nobody_sees_the_cards_of_another() {
        let now = Instant::now();
        let mut table = table(3, now);
        table.act(ANN, Action::Start, now).unwrap();
        table.enter(9, "Watcher".to_owned(), now);
        // A drawn card is a secret as well.
        let turn = table.game().turn().unwrap();
        table
            .act(turn, Action::Draw { step: table.step }, now)
            .unwrap();

        let top = u64::from(u8::from(table.game().top()));
        for sits in [false, true] {
            if sits {
                table.act(9, Action::Sit, now).unwrap();
                table.enter(10, "Another".to_owned(), now);
            }
            assert_eq!(table.seen(9, now)["playing"], sits);
            assert_eq!(table.seen(9, now)["hand"] == json!([]), !sits);
            for id in [ANN, BOB, CAT, 9, 10] {
                let mut allowed = vec![top];
                let players = table.game().players();
                if let Some(player) = players.iter().find(|player| player.id == id) {
                    allowed.extend(player.hand.iter().map(|card| u64::from(u8::from(*card))));
                }
                let mut found = Vec::new();
                cards_in(&table.seen(id, now), &mut found);
                assert!(found.len() >= allowed.len(), "{id} does not see their own");
                assert!(found.iter().all(|card| allowed.contains(card)), "{id}");
            }
        }
        let text = table.seen(ANN, now).to_string();
        assert!(!text.contains(&table.people[&BOB].key), "a key got out");
    }

    impl Table {
        fn told(&self) -> Value {
            serde_json::to_value(self.history()).unwrap()
        }
    }

    #[test]
    fn the_history_tells_the_whole_game_and_no_secrets() {
        let now = Instant::now();
        let hands: [&[&str]; 3] = [&["r+2", "w4"], &["y1", "y2"], &["b1", "b2"]];
        let mut table = playing(game(&hands, "r7", &["g9"]), now);
        assert_eq!(table.told(), json!({"round": 1, "entries": []}));
        let card = table.card(ANN, "r+2");
        table.act(ANN, card, now).unwrap();
        table
            .act(CAT, Action::Draw { step: table.step }, now)
            .unwrap();
        table.act(ANN, Action::Leave, now).unwrap();
        let entries = table.told()["entries"].clone();
        let red = json!({"id": 23, "color": "red", "face": "draw2"});
        assert_eq!(
            entries,
            json!([
                {"what": "played", "player": ANN, "card": red, "color": "red"},
                {"what": "drew", "player": BOB, "count": 2},
                {"what": "skipped", "player": BOB},
                {"what": "drew", "player": CAT, "count": 1},
                {"what": "out", "player": ANN},
            ])
        );
        // Asking changes nothing.
        let before = (table.moment, table.step, table.wake_at());
        let _ = table.history();
        assert_eq!((table.moment, table.step, table.wake_at()), before);
    }

    #[test]
    fn the_history_stays_until_the_next_game() {
        let now = Instant::now();
        let mut table = playing(game(&[&["r1"], &["y1"]], "r7", &[]), now);
        assert_eq!(
            Table::open("code".to_owned(), None, 1, now).told()["entries"],
            json!([])
        );
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        let count = |table: &Table| table.told()["entries"].as_array().unwrap().len();
        assert_eq!(
            (table.seen(ANN, now)["stage"].clone(), count(&table)),
            (json!("finished"), 2)
        );
        table.act(BOB, Action::Sit, now).unwrap();
        table.act(ANN, Action::Sit, now).unwrap();
        assert_eq!(
            (table.told()["round"].clone(), count(&table)),
            (json!(2), 2)
        );

        let saved = serde_json::to_string(&table).unwrap();
        let mut table: Table = serde_json::from_str(&saved).unwrap();
        table = table.restored(now);
        assert_eq!(count(&table), 2);
        table.connected(ANN);
        table.connected(BOB);
        table.act(BOB, Action::Start, now).unwrap();
        assert_eq!(count(&table), 0);
    }

    #[test]
    fn a_table_saved_before_there_was_a_history_goes_on() {
        let now = Instant::now();
        let hands: [&[&str]; 2] = [&["r1", "b1"], &["y1", "y2"]];
        let mut saved = serde_json::to_value(playing(game(&hands, "r7", &[]), now)).unwrap();
        assert!(saved.as_object_mut().unwrap().remove("history").is_some());
        let mut table: Table = serde_json::from_value(saved).unwrap();
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        assert_eq!(table.told()["entries"][0]["what"], "played");
    }

    #[test]
    fn a_very_long_game_forgets_its_beginning() {
        let now = Instant::now();
        let hands: [&[&str]; 2] = [&["r1", "b1"], &["y1", "y2"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        for count in 1..=700 {
            table.after_move(vec![Event::Drew { player: ANN, count }], false, now);
        }
        let entries = table.told()["entries"].clone();
        let entries = entries.as_array().unwrap();
        assert_eq!(entries.len(), 600);
        assert_eq!(
            (&entries[0]["count"], &entries[599]["count"]),
            (&json!(101), &json!(700))
        );
    }

    #[test]
    fn a_game_that_ends_shows_the_places_for_an_hour() {
        let now = Instant::now();
        let hands: [&[&str]; 3] = [&["r1"], &["y1", "y2"], &["y3"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        let seen = table.seen(BOB, now);
        assert_eq!(seen["stage"], "finished");
        assert_eq!(
            seen["places"][0],
            json!({"place": 1, "id": ANN, "name": "Ann", "cards": 0})
        );
        let place = |place, name: &str, cards| Place {
            place,
            name: name.to_owned(),
            cards: Some(cards),
        };
        assert_eq!(
            table.report().stage,
            Reported::Finished {
                places: vec![place(1, "Ann", 0), place(2, "Cat", 1), place(3, "Bob", 2)]
            }
        );
        assert!(!table.tick(now + secs(3599)));
        assert!(table.tick(now + secs(3600)));
        assert!(table.is_closed());
    }

    #[test]
    fn another_round_starts_with_whoever_wants_it() {
        let now = Instant::now();
        let mut table = playing(game(&[&["r1"], &["y1"], &["y3"]], "r7", &[]), now);
        assert_eq!(table.act(CAT, Action::Sit, now), Err(Refused::GameIsOn));
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();

        table.act(CAT, Action::Sit, now).unwrap();
        assert_eq!(table.report().round, 2);
        let seen = table.seen(BOB, now);
        assert_eq!(seats(&seen), [CAT]);
        assert_eq!(
            (&seen["seated"], &seen["starter"]),
            (&json!(false), &json!(CAT))
        );
        assert_eq!(seen["last"][0]["name"], "Ann");

        table.act(ANN, Action::Sit, now).unwrap();
        assert_eq!(
            table.act(ANN, Action::Start, now),
            Err(Refused::NotYourStart)
        );
        table.act(CAT, Action::Start, now).unwrap();
        assert_eq!(table.game().players().len(), 2);
    }

    #[test]
    fn the_report_follows_the_table() {
        let now = Instant::now();
        let mut table = table(2, now);
        let players = vec!["Ann".to_owned(), "Bob".to_owned()];
        let report = table.report();
        assert_eq!((report.code.as_str(), report.round), ("code", 1));
        assert_eq!(
            report.stage,
            Reported::Waiting {
                players: players.clone()
            }
        );
        table.act(ANN, Action::Start, now).unwrap();
        let Reported::Playing { players: mut named } = table.report().stage else {
            panic!("the game is on");
        };
        named.sort();
        assert_eq!(named, players);
    }

    #[test]
    fn a_table_read_back_goes_on() {
        let now = Instant::now();
        let hands: [&[&str]; 2] = [&["r1", "b1", "b2"], &["y1", "y2"]];
        let mut table = playing(game(&hands, "r7", &[]), now);
        let key = table.enter(BOB, "Bob".to_owned(), now);
        let written = serde_json::to_string(&table).unwrap();

        let later = now + secs(500);
        let read: Table = serde_json::from_str(&written).unwrap();
        let mut read = read.restored(later);
        assert_eq!(read.game(), table.game());
        assert_eq!(read.who(&key), Some(BOB));
        assert_eq!(read.seen(ANN, later)["left_ms"], 60_000);
        assert_eq!(read.seen(ANN, later)["players"][1]["here"], false);
        read.act(ANN, read.card(ANN, "r1"), later).unwrap();
        assert_eq!(read.game().turn(), Some(BOB));
    }

    #[test]
    fn seats_read_back_wait_for_their_people_anew() {
        let now = Instant::now();
        let written = serde_json::to_string(&table(2, now)).unwrap();
        let read: Table = serde_json::from_str(&written).unwrap();
        let mut read = read.restored(now);
        read.connected(ANN);
        assert!(!read.tick(now + secs(29)));
        assert!(read.tick(now + secs(30)));
        assert_eq!(seats(&read.seen(ANN, now)), [ANN]);
    }

    #[test]
    fn what_happened_is_told_with_its_number() {
        let now = Instant::now();
        let mut table = playing(game(&[&["r1", "b1", "b2"], &["y1"]], "r7", &[]), now);
        let before = table.seen(BOB, now)["moment"].as_u64().unwrap();
        table.act(ANN, table.card(ANN, "r1"), now).unwrap();
        let seen = table.seen(BOB, now);
        assert_eq!(seen["moment"], before + 1);
        assert_eq!(seen["events"][0]["what"], "played");
        // Somebody's page closing is no event of the game.
        table.disconnected(ANN, now);
        assert_eq!(table.seen(BOB, now)["moment"], before + 1);
    }
}
