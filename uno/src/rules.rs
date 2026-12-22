//! The rules of the game. No clock and no network here: whoever runs the
//! game says when a turn has run out.

use fastrand::Rng;
use serde::{Deserialize, Deserializer, Serialize};

use crate::cards::{Card, Color, Face, new_deck};

pub const FEWEST_PLAYERS: usize = 2;
pub const MOST_PLAYERS: usize = 10;
const HAND: usize = 7;
/// Turns missed in a row that put a player out of the game.
const MISSES: u8 = 2;
/// What being caught without "УНО!" costs.
const CAUGHT: usize = 2;

/// What a group may choose before a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    pub stack: Stack,
    /// Whether the others play on after somebody has got rid of their cards.
    pub to_last: bool,
}

/// Which cards that make the next player draw may be answered with another
/// one, so that the player after them draws for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stack {
    Never,
    /// A Draw Two with a Draw Two.
    Twos,
    /// Also a Draw Two or a Wild Draw Four with a Wild Draw Four.
    Any,
}

impl Rules {
    /// The official ones.
    pub const CLASSIC: Self = Self {
        stack: Stack::Never,
        to_last: false,
    };

    /// Those of a game saved before there was a choice.
    fn classic() -> Self {
        Self::CLASSIC
    }
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            stack: Stack::Twos,
            to_last: true,
        }
    }
}

/// Reads a list, or the one or nobody that older saves have in its place.
fn one_or_more<'de, D: Deserializer<'de>>(saved: D) -> Result<Vec<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        One(Option<u64>),
        More(Vec<u64>),
    }
    Ok(match Saved::deserialize(saved)? {
        Saved::One(one) => one.into_iter().collect(),
        Saved::More(all) => all,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    pub id: u64,
    pub hand: Vec<Card>,
    /// Whether they said "УНО!" for the card they are about to have left, or have.
    pub called: bool,
    /// Turns missed in a row.
    missed: u8,
    /// For those who left the game: how many had left before them.
    out: Option<u32>,
    /// The place of those who got rid of their cards.
    #[serde(default)]
    place: Option<u32>,
}

impl Player {
    #[must_use]
    pub fn is_out(&self) -> bool {
        self.out.is_some()
    }

    #[must_use]
    pub fn place(&self) -> Option<u32> {
        self.place
    }

    /// Whether they still have turns to take.
    fn plays(&self) -> bool {
        self.out.is_none() && self.place.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Game {
    /// In the order they sit, those who left included.
    players: Vec<Player>,
    /// The top card is the last.
    deck: Vec<Card>,
    /// The cards played; the top one is the last.
    pile: Vec<Card>,
    /// The colour to match: that of the top card, or the one chosen for a Wild.
    color: Color,
    /// Whose turn it is, as a place in `players`.
    turn: usize,
    clockwise: bool,
    /// The card drawn in this turn, while the player decides whether to play it.
    drawn: Option<Card>,
    /// Those who have one card left and did not say so, who forgot first at
    /// the front. An older save names one of them at most, as `exposed`.
    #[serde(default, alias = "exposed", deserialize_with = "one_or_more")]
    forgot: Vec<u64>,
    #[serde(default)]
    over: bool,
    #[serde(default = "Rules::classic")]
    rules: Rules,
    /// How many cards whoever's turn it is has to take, unless they answer
    /// with a card that passes them on.
    #[serde(default)]
    owed: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// `color` is the choice for a Wild; for other cards it means nothing.
    Play {
        card: Card,
        color: Option<Color>,
    },
    Draw,
    /// Keep the card just drawn.
    Pass,
    /// "УНО!"
    Uno,
    /// "You did not say УНО!"
    Catch {
        player: u64,
    },
    /// Leave the game for good.
    Leave,
}

/// Why a move was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    /// The game is over, or the player is not in it.
    NotPlaying,
    NotYourTurn,
    NotYourCard,
    DoesNotFit,
    /// A Wild needs a colour.
    NeedsColor,
    /// After drawing, only the drawn card may be played.
    OnlyTheDrawnCard,
    /// One card a turn.
    AlreadyDrew,
    /// Passing is for the card just drawn.
    DrawFirst,
    /// There is nothing to say "УНО!" about.
    NothingToCall,
    /// Nobody to catch: they said it in time, or somebody was faster.
    NobodyToCatch,
    /// It is too late to join, or there is no room.
    CannotJoin,
}

/// What a move led to, in the order it happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Event {
    Played {
        player: u64,
        card: Card,
        color: Color,
    },
    Drew {
        player: u64,
        count: usize,
    },
    Skipped {
        player: u64,
    },
    Reversed,
    Called {
        player: u64,
    },
    Caught {
        player: u64,
        by: u64,
    },
    /// The pile became the deck.
    Reshuffled,
    TimedOut {
        player: u64,
    },
    Out {
        player: u64,
    },
    /// Got rid of the last card.
    Finished {
        player: u64,
        place: u32,
    },
    /// Sat down in the middle of the game.
    Joined {
        player: u64,
    },
}

impl Game {
    /// Seats the players in a random order and deals the cards. The first
    /// card up is a number, so the first player starts with a plain turn.
    ///
    /// # Panics
    /// When there are fewer than two players or more than ten.
    #[must_use]
    pub fn deal(players: Vec<u64>, rules: Rules, rng: &mut Rng) -> Self {
        assert!(
            (FEWEST_PLAYERS..=MOST_PLAYERS).contains(&players.len()),
            "a game is for 2 to 10 players"
        );
        let mut deck = new_deck();
        rng.shuffle(&mut deck);
        let mut players: Vec<Player> = players
            .into_iter()
            .map(|id| Player {
                id,
                hand: deck.split_off(deck.len() - HAND),
                called: false,
                missed: 0,
                out: None,
                place: None,
            })
            .collect();
        rng.shuffle(&mut players);

        // Ten hands hold 70 cards and there are 76 numbers: one is always left.
        let is_number = |card: &Card| matches!(card.face(), Face::Number(_));
        let first = deck.iter().rposition(is_number);
        let first = deck.remove(first.expect("a number is left in the deck"));
        Self {
            players,
            deck,
            pile: vec![first],
            color: first.color().expect("a number has a colour"),
            turn: 0,
            clockwise: true,
            drawn: None,
            forgot: Vec::new(),
            over: false,
            rules,
            owed: 0,
        }
    }

    /// Whether `player` may sit down in the middle of the game.
    #[must_use]
    pub fn may_join(&self, player: u64) -> bool {
        // All the played cards but the top one can be dealt again.
        let to_deal = self.deck.len() + self.pile.len() - 1;
        !self.over
            && !self.has(player)
            && self.players.len() < MOST_PLAYERS
            && self.players.iter().all(|one| one.place.is_none())
            && to_deal >= HAND
    }

    /// Whether `player` has or had a seat in this game.
    fn has(&self, player: u64) -> bool {
        self.players.iter().any(|one| one.id == player)
    }

    /// Seats one more player, who gets their turn after everybody else.
    ///
    /// # Errors
    /// When they may not join.
    pub fn join(&mut self, player: u64, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        if !self.may_join(player) {
            return Err(Refused::CannotJoin);
        }
        // Behind whoever's turn it is, as the game goes round.
        let seat = self.turn + usize::from(!self.clockwise);
        self.turn += usize::from(self.clockwise);
        self.players.insert(
            seat,
            Player {
                id: player,
                hand: Vec::new(),
                called: false,
                missed: 0,
                out: None,
                place: None,
            },
        );
        let mut events = vec![Event::Joined { player }];
        self.give(seat, HAND, &mut events, rng);
        Ok(events)
    }

    /// Makes the move of `player`. A move that is refused changes nothing.
    ///
    /// # Errors
    /// Says why the move is refused.
    pub fn act(&mut self, player: u64, action: Move, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        if self.over {
            return Err(Refused::NotPlaying);
        }
        let seat = self.seat(player).ok_or(Refused::NotPlaying)?;
        match action {
            Move::Uno => self.call(seat),
            Move::Catch { player } => self.catch(player, seat, rng),
            Move::Leave => Ok(self.leave(seat)),
            _ if seat != self.turn => Err(Refused::NotYourTurn),
            Move::Play { card, color } => self.play(card, color, rng),
            Move::Draw => self.draw(rng),
            Move::Pass => self.pass(),
        }
    }

    /// The time of the current turn ran out: the player draws a card, or those
    /// they owe, and the turn passes. When it is not the first time they are
    /// out of the game.
    pub fn time_out(&mut self, rng: &mut Rng) -> Vec<Event> {
        if self.over {
            return Vec::new();
        }
        let seat = self.turn;
        let player = self.players[seat].id;
        let mut events = vec![Event::TimedOut { player }];
        self.settle(player);
        self.players[seat].missed += 1;
        if self.players[seat].missed >= MISSES {
            events.extend(self.leave(seat));
            return events;
        }
        if self.owed > 0 {
            self.pay(seat, &mut events, rng);
        } else if self.drawn.is_none() {
            self.give(seat, 1, &mut events, rng);
        }
        self.end_turn(self.after(seat));
        events
    }

    /// Whether `card` goes on the pile now, from the hand of `player`.
    #[must_use]
    pub fn fits(&self, player: u64, card: Card) -> bool {
        if self.owed > 0 {
            return self.answers(card);
        }
        match card.face() {
            Face::Wild => true,
            Face::WildDrawFour => (self.seat(player)).is_some_and(|seat| {
                let hand = &self.players[seat].hand;
                hand.iter().all(|card| card.color() != Some(self.color))
            }),
            face => card.color() == Some(self.color) || face == self.top().face(),
        }
    }

    /// The cards `player` may play right now: none when it is not their turn.
    #[must_use]
    pub fn playable(&self, player: u64) -> Vec<Card> {
        if self.turn() != Some(player) {
            return Vec::new();
        }
        let hand = self.players[self.turn].hand.iter().copied();
        hand.filter(|card| self.drawn.is_none_or(|drawn| drawn == *card))
            .filter(|card| self.fits(player, *card))
            .collect()
    }

    /// Whether `player` has something to say "УНО!" about.
    #[must_use]
    pub fn may_call(&self, player: u64) -> bool {
        if self.turn() == Some(player) {
            let player = &self.players[self.turn];
            if player.hand.len() == 2 && !player.called {
                return true;
            }
        }
        !self.over && self.forgot.contains(&player)
    }

    /// The players from first to last: the place, who took it and the cards
    /// they have left, or `None` when they left the game.
    #[must_use]
    pub fn places(&self) -> Vec<(u32, u64, Option<u32>)> {
        let left = |player: &Player| u32::try_from(player.hand.len()).unwrap_or(u32::MAX);
        let mut order: Vec<&Player> = self.players.iter().collect();
        order.sort_by_key(|player| match (player.place, player.out) {
            (Some(place), _) => (0, place),
            (None, None) => (1, left(player)),
            // Who left first is the last.
            (None, Some(before)) => (2, u32::MAX - before),
        });

        let mut places: Vec<(u32, u64, Option<u32>)> = Vec::with_capacity(order.len());
        for (place, player) in (1..).zip(order) {
            let cards = (!player.is_out()).then(|| left(player));
            // Equal numbers of cards left share a place.
            let shared = (places.last())
                .filter(|(_, _, theirs)| player.plays() && *theirs == cards)
                .map(|(place, _, _)| *place);
            places.push((shared.unwrap_or(place), player.id, cards));
        }
        places
    }

    #[must_use]
    pub fn players(&self) -> &[Player] {
        &self.players
    }

    #[must_use]
    pub fn is_playing(&self, player: u64) -> bool {
        !self.over && self.seat(player).is_some()
    }

    /// Whose turn it is; `None` once the game is over.
    #[must_use]
    pub fn turn(&self) -> Option<u64> {
        (!self.over).then(|| self.players[self.turn].id)
    }

    /// # Panics
    /// Never: a card lies on the pile from the first deal on.
    #[must_use]
    pub fn top(&self) -> Card {
        *self.pile.last().expect("the pile always has a card")
    }

    #[must_use]
    pub fn color(&self) -> Color {
        self.color
    }

    #[must_use]
    pub fn clockwise(&self) -> bool {
        self.clockwise
    }

    #[must_use]
    pub fn cards_in_deck(&self) -> usize {
        self.deck.len()
    }

    #[must_use]
    pub fn drawn(&self) -> Option<Card> {
        self.drawn
    }

    /// Who may be caught without "УНО!", whoever forgot first at the front.
    #[must_use]
    pub fn forgot(&self) -> &[u64] {
        &self.forgot
    }

    #[must_use]
    pub fn is_over(&self) -> bool {
        self.over
    }

    /// The cards whoever's turn it is takes, unless they answer.
    #[must_use]
    pub fn owed(&self) -> usize {
        self.owed
    }

    #[must_use]
    pub fn rules(&self) -> Rules {
        self.rules
    }

    fn play(
        &mut self,
        card: Card,
        choice: Option<Color>,
        rng: &mut Rng,
    ) -> Result<Vec<Event>, Refused> {
        let seat = self.turn;
        let player = self.players[seat].id;
        let place = (self.players[seat].hand.iter())
            .position(|held| *held == card)
            .ok_or(Refused::NotYourCard)?;
        if self.drawn.is_some_and(|drawn| drawn != card) {
            return Err(Refused::OnlyTheDrawnCard);
        }
        if !self.fits(player, card) {
            return Err(Refused::DoesNotFit);
        }
        let color = card.color().or(choice).ok_or(Refused::NeedsColor)?;

        self.settle(player);
        self.color = color;
        self.pile.push(card);
        let hand = &mut self.players[seat].hand;
        hand.remove(place);
        let left = hand.len();
        self.players[seat].missed = 0;
        let mut events = vec![Event::Played {
            player,
            card,
            color,
        }];

        // Between two players, turning around means the same one again.
        let turns_back = card.face() == Face::Reverse && self.playing() == 2;
        match card.face() {
            Face::DrawTwo => self.owed += 2,
            Face::WildDrawFour => self.owed += 4,
            Face::Reverse if !turns_back => {
                self.clockwise = !self.clockwise;
                events.push(Event::Reversed);
            }
            _ => {}
        }
        if left == 0 {
            self.finish(seat, &mut events);
        } else if left == 1 && !self.players[seat].called {
            self.forgot.push(player);
        }

        let next = self.after(seat);
        let answers = |card: &Card| self.answers(*card);
        let takes = self.owed > 0 && (self.over || !self.players[next].hand.iter().any(answers));
        if takes {
            self.pay(next, &mut events, rng);
        }
        if self.over {
            return Ok(events);
        }
        if takes || turns_back || card.face() == Face::Skip {
            let player = self.players[next].id;
            events.push(Event::Skipped { player });
            self.end_turn(self.after(next));
        } else {
            self.end_turn(next);
        }
        Ok(events)
    }

    fn draw(&mut self, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        if self.drawn.is_some() {
            return Err(Refused::AlreadyDrew);
        }
        let seat = self.turn;
        self.settle(self.players[seat].id);
        self.players[seat].missed = 0;
        let mut events = Vec::new();
        if self.owed > 0 {
            self.pay(seat, &mut events, rng);
            let player = self.players[seat].id;
            events.push(Event::Skipped { player });
            self.end_turn(self.after(seat));
            return Ok(events);
        }
        self.drawn = (self.give(seat, 1, &mut events, rng))
            .filter(|card| self.fits(self.players[seat].id, *card));
        if self.drawn.is_none() {
            self.end_turn(self.after(seat));
        }
        Ok(events)
    }

    fn pass(&mut self) -> Result<Vec<Event>, Refused> {
        if self.drawn.is_none() {
            return Err(Refused::DrawFirst);
        }
        self.end_turn(self.after(self.turn));
        Ok(Vec::new())
    }

    fn call(&mut self, seat: usize) -> Result<Vec<Event>, Refused> {
        let player = self.players[seat].id;
        if !self.may_call(player) {
            return Err(Refused::NothingToCall);
        }
        self.players[seat].called = true;
        self.settle(player);
        Ok(vec![Event::Called { player }])
    }

    fn catch(&mut self, player: u64, by: usize, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        let by = self.players[by].id;
        let seat = (self.seat(player))
            .filter(|_| self.forgot.contains(&player) && player != by)
            .ok_or(Refused::NobodyToCatch)?;
        self.settle(player);
        let mut events = vec![Event::Caught { player, by }];
        self.give(seat, CAUGHT, &mut events, rng);
        Ok(events)
    }

    /// It is too late to catch `player`, or there is nothing left to catch them at.
    fn settle(&mut self, player: u64) {
        self.forgot.retain(|forgot| *forgot != player);
    }

    /// Takes a player out of the game; their cards go under the deck.
    fn leave(&mut self, seat: usize) -> Vec<Event> {
        let gone = self.players.iter().filter(|one| one.is_out()).count();
        let next = self.after(seat);
        let player = &mut self.players[seat];
        player.out = u32::try_from(gone).ok();
        let hand = std::mem::take(&mut player.hand);
        let events = vec![Event::Out { player: player.id }];
        self.deck.splice(0..0, hand);
        self.settle(self.players[seat].id);

        let had_the_turn = seat == self.turn;
        if had_the_turn {
            self.owed = 0;
        }
        self.over = self.playing() == 1;
        if had_the_turn || self.over {
            self.end_turn(next);
        }
        events
    }

    /// Gives the next place to a player without cards.
    fn finish(&mut self, seat: usize, events: &mut Vec<Event>) {
        let done = self.players.iter().filter_map(|one| one.place).max();
        let place = done.unwrap_or(0) + 1;
        let player = &mut self.players[seat];
        player.place = Some(place);
        events.push(Event::Finished {
            player: player.id,
            place,
        });
        self.over = !self.rules.to_last || self.playing() == 1;
    }

    /// Whether `card` passes on what is owed for the card on top.
    fn answers(&self, card: Card) -> bool {
        match (self.top().face(), card.face()) {
            (Face::DrawTwo, Face::DrawTwo) => self.rules.stack != Stack::Never,
            (Face::DrawTwo | Face::WildDrawFour, Face::WildDrawFour) => {
                self.rules.stack == Stack::Any
            }
            _ => false,
        }
    }

    /// Gives a player all the cards that are owed.
    fn pay(&mut self, seat: usize, events: &mut Vec<Event>, rng: &mut Rng) {
        let count = std::mem::take(&mut self.owed);
        self.give(seat, count, events, rng);
    }

    /// How many are still in the game.
    fn playing(&self) -> usize {
        self.players.iter().filter(|one| one.plays()).count()
    }

    /// Who comes after `seat`, past those who do not play any more.
    fn after(&self, seat: usize) -> usize {
        let count = self.players.len();
        let step = if self.clockwise { 1 } else { count - 1 };
        let mut next = (seat + step) % count;
        while !self.players[next].plays() && next != seat {
            next = (next + step) % count;
        }
        next
    }

    fn end_turn(&mut self, next: usize) {
        let player = &mut self.players[self.turn];
        if player.hand.len() != 1 {
            player.called = false;
        }
        self.drawn = None;
        self.turn = next;
    }

    /// Gives `count` cards off the deck, or as many as there are. Returns the last.
    fn give(
        &mut self,
        seat: usize,
        count: usize,
        events: &mut Vec<Event>,
        rng: &mut Rng,
    ) -> Option<Card> {
        let mut given = Vec::with_capacity(count);
        for _ in 0..count {
            if self.deck.is_empty() && self.pile.len() > 1 {
                let top = self.pile.len() - 1;
                self.deck.extend(self.pile.drain(..top));
                rng.shuffle(&mut self.deck);
                events.push(Event::Reshuffled);
            }
            given.extend(self.deck.pop());
        }
        let player = &mut self.players[seat];
        player.called = false;
        player.hand.extend(&given);
        let (player, held) = (player.id, player.hand.len());
        if held != 1 {
            self.settle(player);
        }
        events.push(Event::Drew {
            player,
            count: given.len(),
        });
        given.last().copied()
    }

    /// The place at the table of a player who is still in the game.
    fn seat(&self, player: u64) -> Option<usize> {
        (self.players.iter()).position(|one| one.id == player && one.plays())
    }
}

/// Games laid out by hand, for the tests.
#[cfg(test)]
pub(crate) mod staged {
    use super::{Game, Player, Rules, Stack};
    use crate::cards::{Card, Color, Face, new_deck};

    /// A card by its short name: a letter for the colour and a number, `s`,
    /// `r` or `+2`; `w` and `w4` for the Wilds.
    pub fn is(card: Card, name: &str) -> bool {
        let face = |name: &str| match name {
            "s" => Face::Skip,
            "r" => Face::Reverse,
            "+2" => Face::DrawTwo,
            number => Face::Number(number.parse().unwrap()),
        };
        match name {
            "w" => card.face() == Face::Wild,
            "w4" => card.face() == Face::WildDrawFour,
            _ => {
                let (color, rest) = name.split_at(1);
                let color = match color {
                    "r" => Color::Red,
                    "y" => Color::Yellow,
                    "g" => Color::Green,
                    _ => Color::Blue,
                };
                card.color() == Some(color) && card.face() == face(rest)
            }
        }
    }

    impl Game {
        #[must_use]
        pub fn with(mut self, stack: Stack, to_last: bool) -> Self {
            self.rules = Rules { stack, to_last };
            self
        }
    }

    fn take(deck: &mut Vec<Card>, name: &str) -> Card {
        let place = deck.iter().position(|card| is(*card, name)).unwrap();
        deck.remove(place)
    }

    /// Ann, Bob, Cat… with these hands and `top` on the pile; `next` are the
    /// cards that will be drawn first. The turn is Ann's.
    pub fn game(hands: &[&[&str]], top: &str, next: &[&str]) -> Game {
        let mut deck = new_deck();
        let top = take(&mut deck, top);
        let players = (1..)
            .zip(hands)
            .map(|(id, hand)| Player {
                id,
                hand: hand.iter().map(|name| take(&mut deck, name)).collect(),
                called: false,
                missed: 0,
                out: None,
                place: None,
            })
            .collect();
        let next: Vec<Card> = next.iter().map(|name| take(&mut deck, name)).collect();
        deck.extend(next.into_iter().rev());
        Game {
            players,
            deck,
            pile: vec![top],
            color: top.color().unwrap(),
            turn: 0,
            clockwise: true,
            drawn: None,
            forgot: Vec::new(),
            over: false,
            rules: Rules::CLASSIC,
            owed: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use fastrand::Rng;

    use super::staged::{game, is};
    use super::{Event, Game, Move, Refused, Rules, Stack};
    use crate::cards::{COLORS, Card, Color, Face, new_deck};

    /// The players of `game`, in the order of their turns.
    const ANN: u64 = 1;
    const BOB: u64 = 2;
    const CAT: u64 = 3;
    const NOBODY: [u64; 0] = [];

    impl Game {
        /// The card of `player` with this short name.
        fn card(&self, player: u64, name: &str) -> Card {
            let hand = &self
                .players
                .iter()
                .find(|one| one.id == player)
                .unwrap()
                .hand;
            *hand.iter().find(|card| is(**card, name)).unwrap()
        }

        fn put(&mut self, player: u64, name: &str) -> Result<Vec<Event>, Refused> {
            self.put_as(player, name, None)
        }

        fn put_as(
            &mut self,
            player: u64,
            name: &str,
            color: Option<Color>,
        ) -> Result<Vec<Event>, Refused> {
            let card = self.card(player, name);
            self.act(player, Move::Play { card, color }, &mut Rng::with_seed(1))
        }

        fn make(&mut self, player: u64, action: Move) -> Result<Vec<Event>, Refused> {
            self.act(player, action, &mut Rng::with_seed(1))
        }

        fn cards_of(&self, player: u64) -> usize {
            (self.players.iter().find(|one| one.id == player).unwrap())
                .hand
                .len()
        }
    }

    fn friends(count: u64) -> Vec<u64> {
        (1..=count).collect()
    }

    #[test]
    fn everyone_gets_seven_cards_and_the_first_card_up_is_a_number() {
        for seed in 0..200 {
            let game = Game::deal(friends(10), Rules::default(), &mut Rng::with_seed(seed));
            assert!(game.players().iter().all(|player| player.hand.len() == 7));
            assert!(matches!(game.top().face(), Face::Number(_)));
            assert_eq!(Some(game.color()), game.top().color());
            assert_eq!(game.cards_in_deck(), 108 - 71);
            assert_eq!(game.turn(), Some(game.players()[0].id));
        }
    }

    #[test]
    fn who_starts_is_up_to_chance() {
        let first: HashSet<_> = (0..50)
            .map(|seed| Game::deal(friends(3), Rules::default(), &mut Rng::with_seed(seed)).turn())
            .collect();
        assert_eq!(first.len(), 3);
    }

    #[test]
    fn a_card_fits_by_colour_number_or_symbol() {
        let game = game(&[&["r1", "b7", "b8", "bs", "w"], &["y1"]], "r7", &[]);
        let fits = |name| game.fits(ANN, game.card(ANN, name));
        assert!(fits("r1") && fits("b7") && fits("w"));
        assert!(!fits("b8") && !fits("bs"));
    }

    #[test]
    fn a_symbol_fits_the_same_symbol_of_another_colour() {
        let mut game = game(
            &[&["rs", "b1"], &["bs", "y1", "y2"], &["b2", "g3"]],
            "r7",
            &[],
        );
        game.put(ANN, "rs").unwrap();
        // Bob was skipped, so it is Cat who faces the red Skip.
        assert_eq!(game.turn(), Some(CAT));
        assert!(game.fits(BOB, game.card(BOB, "bs")));
        assert!(!game.fits(BOB, game.card(BOB, "y1")));
    }

    #[test]
    fn a_card_that_does_not_fit_is_refused_and_nothing_changes() {
        let mut game = game(&[&["b8", "b1"], &["y1"]], "r7", &[]);
        let before = game.clone();
        assert_eq!(game.put(ANN, "b8"), Err(Refused::DoesNotFit));
        assert_eq!(game.put(BOB, "y1"), Err(Refused::NotYourTurn));
        let card = game.card(BOB, "y1");
        assert_eq!(
            game.make(ANN, Move::Play { card, color: None }),
            Err(Refused::NotYourCard)
        );
        assert_eq!(game.make(ANN, Move::Pass), Err(Refused::DrawFirst));
        assert_eq!(game.make(9, Move::Draw), Err(Refused::NotPlaying));
        assert_eq!(game, before);
    }

    #[test]
    fn a_played_card_passes_the_turn() {
        let mut game = game(&[&["r1", "b1", "b2"], &["y1", "y2"], &["y3"]], "r7", &[]);
        let card = game.card(ANN, "r1");
        assert_eq!(
            game.put(ANN, "r1").unwrap(),
            [Event::Played {
                player: ANN,
                card,
                color: Color::Red
            }]
        );
        assert_eq!(game.top(), card);
        assert_eq!(game.turn(), Some(BOB));
        assert_eq!(game.cards_of(ANN), 2);
    }

    #[test]
    fn a_drawn_card_that_fits_may_be_played_or_kept() {
        let mut game = game(&[&["r1", "b1"], &["y1"]], "r7", &["r5"]);
        let mut other = game.clone();

        game.make(ANN, Move::Draw).unwrap();
        assert_eq!(game.turn(), Some(ANN));
        assert_eq!(game.put(ANN, "r1"), Err(Refused::OnlyTheDrawnCard));
        assert_eq!(game.make(ANN, Move::Draw), Err(Refused::AlreadyDrew));
        assert_eq!(game.playable(ANN), [game.card(ANN, "r5")]);
        game.put(ANN, "r5").unwrap();
        assert_eq!((game.turn(), game.cards_of(ANN)), (Some(BOB), 2));

        other.make(ANN, Move::Draw).unwrap();
        other.make(ANN, Move::Pass).unwrap();
        assert_eq!((other.turn(), other.cards_of(ANN)), (Some(BOB), 3));
    }

    #[test]
    fn a_drawn_card_that_does_not_fit_passes_the_turn() {
        let mut game = game(&[&["r1", "b1"], &["y1"]], "r7", &["g5"]);
        assert_eq!(
            game.make(ANN, Move::Draw).unwrap(),
            [Event::Drew {
                player: ANN,
                count: 1
            }]
        );
        assert_eq!((game.turn(), game.cards_of(ANN)), (Some(BOB), 3));
    }

    #[test]
    fn the_cards_one_may_play_are_shown_only_in_their_turn() {
        let game = game(&[&["r1", "b1", "w"], &["r2"]], "r7", &[]);
        assert_eq!(
            game.playable(ANN),
            [game.card(ANN, "r1"), game.card(ANN, "w")]
        );
        assert_eq!(game.playable(BOB), []);
    }

    #[test]
    fn draw_two_gives_two_cards_and_takes_the_turn() {
        let mut game = game(&[&["r+2", "b1", "b2"], &["y1"], &["y2"]], "r7", &[]);
        let events = game.put(ANN, "r+2").unwrap();
        assert_eq!(
            events[1..],
            [
                Event::Drew {
                    player: BOB,
                    count: 2
                },
                Event::Skipped { player: BOB }
            ]
        );
        assert_eq!((game.turn(), game.cards_of(BOB)), (Some(CAT), 3));
    }

    #[test]
    fn reverse_turns_the_table_around() {
        let mut game = game(
            &[&["rr", "b1", "b2"], &["y1", "y2"], &["r2", "y3", "y4"]],
            "r7",
            &[],
        );
        assert_eq!(game.put(ANN, "rr").unwrap()[1..], [Event::Reversed]);
        assert_eq!((game.turn(), game.clockwise()), (Some(CAT), false));
        game.put(CAT, "r2").unwrap();
        assert_eq!(game.turn(), Some(BOB));
    }

    #[test]
    fn with_two_players_reverse_is_a_skip() {
        let mut game = game(&[&["rr", "b1", "b2"], &["y1"]], "r7", &[]);
        let events = game.put(ANN, "rr").unwrap();
        assert_eq!(events[1..], [Event::Skipped { player: BOB }]);
        assert_eq!(game.turn(), Some(ANN));
    }

    #[test]
    fn a_wild_needs_a_colour_and_sets_it() {
        let mut game = game(&[&["w", "b1", "b2"], &["y1", "g1", "r1"]], "r7", &[]);
        assert_eq!(game.put(ANN, "w"), Err(Refused::NeedsColor));
        game.put_as(ANN, "w", Some(Color::Green)).unwrap();
        assert_eq!(game.color(), Color::Green);
        assert!(game.fits(BOB, game.card(BOB, "g1")));
        assert!(!game.fits(BOB, game.card(BOB, "r1")));
    }

    #[test]
    fn the_colour_of_a_plain_card_cannot_be_chosen() {
        let mut game = game(&[&["r1", "b1", "b2"], &["y1"]], "r7", &[]);
        game.put_as(ANN, "r1", Some(Color::Green)).unwrap();
        assert_eq!(game.color(), Color::Red);
    }

    #[test]
    fn wild_draw_four_is_for_those_without_the_colour() {
        let mut game = game(
            &[&["w4", "r1", "b2"], &["y1"], &["w4", "g1", "g2"]],
            "r7",
            &[],
        );
        let blue = Some(Color::Blue);
        assert_eq!(game.put_as(ANN, "w4", blue), Err(Refused::DoesNotFit));
        game.put(ANN, "r1").unwrap();
        game.make(BOB, Move::Draw).unwrap();
        if game.turn() == Some(BOB) {
            game.make(BOB, Move::Pass).unwrap();
        }
        let events = game.put_as(CAT, "w4", blue).unwrap();
        assert_eq!(
            events[1..],
            [
                Event::Drew {
                    player: ANN,
                    count: 4
                },
                Event::Skipped { player: ANN }
            ]
        );
        assert_eq!((game.turn(), game.color()), (Some(BOB), Color::Blue));
    }

    #[test]
    fn the_first_without_cards_wins_and_a_last_draw_two_still_counts() {
        let mut game = game(
            &[&["r+2"], &["y1"], &["y2", "y3"], &["g2", "g3"]],
            "r7",
            &[],
        );
        let events = game.put(ANN, "r+2").unwrap();
        assert_eq!(
            events[1..],
            [
                Event::Finished {
                    player: ANN,
                    place: 1
                },
                Event::Drew {
                    player: BOB,
                    count: 2
                },
            ]
        );
        assert_eq!((game.is_over(), game.turn()), (true, None));
        assert_eq!(
            game.places(),
            [
                (1, ANN, Some(0)),
                (2, CAT, Some(2)),
                (2, 4, Some(2)),
                (4, BOB, Some(3))
            ]
        );
        assert_eq!(game.make(BOB, Move::Draw), Err(Refused::NotPlaying));
    }

    #[test]
    fn uno_may_be_said_before_the_card() {
        let mut game = game(&[&["r1", "b1"], &["y1", "y2"]], "r7", &[]);
        assert!(game.may_call(ANN) && !game.may_call(BOB));
        assert_eq!(
            game.make(ANN, Move::Uno).unwrap(),
            [Event::Called { player: ANN }]
        );
        assert_eq!(game.make(ANN, Move::Uno), Err(Refused::NothingToCall));
        game.put(ANN, "r1").unwrap();
        assert_eq!(game.forgot(), NOBODY);
        assert_eq!(
            game.make(BOB, Move::Catch { player: ANN }),
            Err(Refused::NobodyToCatch)
        );
    }

    #[test]
    fn uno_may_be_said_after_the_card_until_somebody_catches() {
        let mut game = game(&[&["r1", "b1"], &["y1", "y2"], &["y3"]], "r7", &[]);
        game.put(ANN, "r1").unwrap();
        assert_eq!(game.forgot(), [ANN]);
        let mut caught = game.clone();

        game.make(ANN, Move::Uno).unwrap();
        assert_eq!(game.forgot(), NOBODY);

        assert_eq!(
            caught.make(ANN, Move::Catch { player: ANN }),
            Err(Refused::NobodyToCatch)
        );
        assert_eq!(
            caught.make(CAT, Move::Catch { player: ANN }).unwrap(),
            [
                Event::Caught {
                    player: ANN,
                    by: CAT
                },
                Event::Drew {
                    player: ANN,
                    count: 2
                }
            ]
        );
        assert_eq!((caught.cards_of(ANN), caught.turn()), (3, Some(BOB)));
        assert_eq!(
            caught.make(BOB, Move::Catch { player: ANN }),
            Err(Refused::NobodyToCatch)
        );
    }

    #[test]
    fn whoever_forgot_may_be_caught_until_their_own_next_move() {
        let hands: [&[&str]; 3] = [&["r1", "b1"], &["r2", "y2", "y4"], &["y3", "g3"]];
        let mut game = game(&hands, "r7", &["g8", "g9"]);
        game.put(ANN, "r1").unwrap();
        game.put(BOB, "r2").unwrap();
        assert_eq!(game.forgot(), [ANN], "Bob's move is not Ann's");
        game.time_out(&mut Rng::with_seed(1));
        assert_eq!((game.turn(), game.forgot()), (Some(ANN), &[ANN][..]));
        let mut caught = game.clone();
        caught.make(CAT, Move::Catch { player: ANN }).unwrap();
        assert_eq!((caught.cards_of(ANN), caught.turn()), (3, Some(ANN)));
        assert_eq!(caught.forgot(), NOBODY);

        let mut slow = game.clone();
        slow.time_out(&mut Rng::with_seed(1));
        game.make(ANN, Move::Draw).unwrap();
        for mut game in [game, slow] {
            assert_eq!(game.forgot(), NOBODY);
            assert_eq!(
                game.make(CAT, Move::Catch { player: ANN }),
                Err(Refused::NobodyToCatch)
            );
        }
    }

    #[test]
    fn several_may_have_forgotten_at_once() {
        let hands: [&[&str]; 3] = [&["r1", "b1"], &["r2", "y2"], &["y3", "g3", "g4"]];
        let mut game = game(&hands, "r7", &[]);
        game.put(ANN, "r1").unwrap();
        game.put(BOB, "r2").unwrap();
        assert_eq!(game.forgot(), [ANN, BOB]);
        // Those who forgot may catch each other.
        game.make(ANN, Move::Catch { player: BOB }).unwrap();
        assert_eq!((game.forgot(), game.cards_of(BOB)), (&[ANN][..], 3));
        game.make(ANN, Move::Uno).unwrap();
        assert_eq!(game.forgot(), NOBODY);
    }

    #[test]
    fn uno_may_be_said_late_in_ones_own_turn() {
        let mut game = game(&[&["r1", "r3"], &["r2", "y2", "y4"]], "r7", &[]);
        game.put(ANN, "r1").unwrap();
        game.put(BOB, "r2").unwrap();
        assert!(game.turn() == Some(ANN) && game.may_call(ANN));
        game.make(ANN, Move::Uno).unwrap();
        assert_eq!(game.make(ANN, Move::Uno), Err(Refused::NothingToCall));
        assert_eq!(
            game.make(BOB, Move::Catch { player: ANN }),
            Err(Refused::NobodyToCatch)
        );
    }

    #[test]
    fn with_more_cards_or_none_there_is_nothing_to_catch() {
        let hands: [&[&str]; 3] = [&["r1", "r3"], &["r2", "y2", "y4"], &["r+2", "g3", "g4"]];
        let start = game(&hands, "r7", &[]).with(Stack::Twos, true);
        let mut takes = start.clone();
        takes.put(ANN, "r1").unwrap();
        takes.put(BOB, "r2").unwrap();
        assert_eq!(takes.forgot(), [ANN]);
        takes.put(CAT, "r+2").unwrap();
        assert_eq!((takes.cards_of(ANN), takes.turn()), (3, Some(BOB)));
        assert!(takes.forgot().is_empty() && !takes.may_call(ANN));

        let mut done = start.clone();
        done.put(ANN, "r1").unwrap();
        done.put(BOB, "r2").unwrap();
        done.make(CAT, Move::Draw).unwrap();
        if done.drawn().is_some() {
            done.make(CAT, Move::Pass).unwrap();
        }
        assert_eq!((done.turn(), done.forgot()), (Some(ANN), &[ANN][..]));
        done.put(ANN, "r3").unwrap();
        assert!(done.forgot().is_empty() && !done.is_over());

        let mut gone = start;
        gone.put(ANN, "r1").unwrap();
        gone.put(BOB, "r2").unwrap();
        gone.make(ANN, Move::Leave).unwrap();
        assert_eq!(gone.forgot(), NOBODY);
    }

    #[test]
    fn whoever_an_older_save_names_may_still_be_caught() {
        let hands: [&[&str]; 3] = [&["r1", "b1"], &["r2", "y2", "y4"], &["y3"]];
        let mut game = game(&hands, "r7", &[]);
        let older = |game: &Game, exposed: Option<u64>| -> Game {
            let mut saved = serde_json::to_value(game).unwrap();
            saved.as_object_mut().unwrap().remove("forgot");
            saved["exposed"] = exposed.into();
            serde_json::from_value(saved).unwrap()
        };
        assert_eq!(older(&game, None), game);
        game.put(ANN, "r1").unwrap();
        let mut read = older(&game, Some(ANN));
        assert_eq!(read, game);
        read.put(BOB, "r2").unwrap();
        read.make(CAT, Move::Catch { player: ANN }).unwrap();
        assert_eq!(read.cards_of(ANN), 3);
    }

    #[test]
    fn uno_said_for_a_card_that_was_not_played_is_forgotten() {
        let mut game = game(&[&["r1", "b1"], &["y1", "y2"]], "r7", &["g5", "g6"]);
        game.make(ANN, Move::Uno).unwrap();
        game.make(ANN, Move::Draw).unwrap();
        assert!(!game.players()[0].called);
    }

    #[test]
    fn the_pile_without_its_top_becomes_the_new_deck() {
        let mut game = game(&[&["r1", "b1", "b2"], &["y1"]], "r7", &[]);
        game.put(ANN, "r1").unwrap();
        let old = std::mem::take(&mut game.deck);
        game.pile.splice(0..0, old);
        let top = game.top();

        let events = game.make(BOB, Move::Draw).unwrap();
        assert_eq!(events[0], Event::Reshuffled);
        assert_eq!(game.pile, [top]);
        assert_eq!(game.cards_in_deck(), 108 - 1 - 2 - 2);
    }

    #[test]
    fn nothing_left_to_draw_passes_the_turn() {
        let mut game = game(&[&["b1", "b2"], &["y1"]], "r7", &[]);
        let rest = std::mem::take(&mut game.deck);
        game.players[1].hand.extend(rest);
        assert_eq!(
            game.make(ANN, Move::Draw).unwrap(),
            [Event::Drew {
                player: ANN,
                count: 0
            }]
        );
        assert_eq!((game.turn(), game.cards_of(ANN)), (Some(BOB), 2));
    }

    #[test]
    fn a_missed_turn_costs_a_card_and_the_second_in_a_row_the_game() {
        let mut game = game(
            &[&["b1", "b2"], &["y1", "y2"], &["y3", "y4"]],
            "r7",
            &["g1", "g2", "g3"],
        );
        let mut rng = Rng::with_seed(1);
        assert_eq!(
            game.time_out(&mut rng),
            [
                Event::TimedOut { player: ANN },
                Event::Drew {
                    player: ANN,
                    count: 1
                }
            ]
        );
        game.make(BOB, Move::Draw).unwrap();
        game.make(CAT, Move::Draw).unwrap();
        assert_eq!(game.turn(), Some(ANN));

        let events = game.time_out(&mut rng);
        assert_eq!(
            events,
            [Event::TimedOut { player: ANN }, Event::Out { player: ANN }]
        );
        assert!(game.players()[0].is_out());
        assert_eq!((game.turn(), game.cards_of(ANN)), (Some(BOB), 0));
    }

    #[test]
    fn a_move_makes_missed_turns_forgotten() {
        let mut game = game(
            &[&["b1", "b2"], &["y1", "y2"]],
            "r7",
            &["g1", "g2", "g3", "g4"],
        );
        let mut rng = Rng::with_seed(1);
        game.time_out(&mut rng);
        game.make(BOB, Move::Draw).unwrap();
        game.make(ANN, Move::Draw).unwrap();
        game.make(BOB, Move::Draw).unwrap();
        game.time_out(&mut rng);
        assert!(!game.players()[0].is_out());
    }

    #[test]
    fn a_turn_that_ran_out_after_drawing_costs_no_second_card() {
        let mut game = game(&[&["b1", "b2"], &["y1", "y2"]], "r7", &["r1"]);
        game.make(ANN, Move::Draw).unwrap();
        assert_eq!(
            game.time_out(&mut Rng::with_seed(1)),
            [Event::TimedOut { player: ANN }]
        );
        assert_eq!((game.turn(), game.cards_of(ANN)), (Some(BOB), 3));
    }

    #[test]
    fn the_cards_of_one_who_leaves_go_under_the_deck() {
        let mut game = game(&[&["b1", "b2"], &["y1", "y2"], &["y3"]], "r7", &["g9"]);
        let hand = game.players()[1].hand.clone();
        let deck = game.cards_in_deck();
        assert_eq!(
            game.make(BOB, Move::Leave).unwrap(),
            [Event::Out { player: BOB }]
        );
        assert_eq!(game.turn(), Some(ANN));
        assert_eq!(game.cards_in_deck(), deck + 2);
        assert_eq!(game.deck[..2], hand[..]);
        game.make(ANN, Move::Draw).unwrap();
        assert_eq!(game.turn(), Some(CAT));
        assert_eq!(game.make(BOB, Move::Draw), Err(Refused::NotPlaying));
    }

    #[test]
    fn the_last_one_left_wins_and_who_left_first_is_last() {
        let mut game = game(&[&["b1", "b2"], &["y1", "y2"], &["y3"]], "r7", &[]);
        game.make(ANN, Move::Leave).unwrap();
        assert_eq!(game.turn(), Some(BOB));
        assert_eq!(
            game.make(CAT, Move::Leave).unwrap(),
            [Event::Out { player: CAT }]
        );
        assert!(game.is_over());
        assert_eq!(
            game.places(),
            [(1, BOB, Some(2)), (2, CAT, None), (3, ANN, None)]
        );
    }

    fn drew(player: u64, count: usize) -> Event {
        Event::Drew { player, count }
    }

    fn finished(player: u64, place: u32) -> Event {
        Event::Finished { player, place }
    }

    #[test]
    fn a_draw_two_may_be_answered_with_another() {
        let hands: [&[&str]; 3] = [&["r+2", "b1", "b2"], &["y+2", "y1", "r1"], &["y2", "y3"]];
        let mut game = game(&hands, "r7", &[]).with(Stack::Twos, true);
        let events = game.put(ANN, "r+2").unwrap();
        assert_eq!(events.len(), 1, "Bob may answer, so nobody draws yet");
        assert_eq!((game.turn(), game.owed()), (Some(BOB), 2));
        assert_eq!(game.playable(BOB), [game.card(BOB, "y+2")]);
        assert_eq!(game.put(BOB, "r1"), Err(Refused::DoesNotFit));

        // Cat has nothing to answer with and takes the cards at once.
        let events = game.put(BOB, "y+2").unwrap();
        assert_eq!(events[1..], [drew(CAT, 4), Event::Skipped { player: CAT }]);
        assert_eq!((game.turn(), game.owed()), (Some(ANN), 0));
        assert_eq!((game.cards_of(BOB), game.cards_of(CAT)), (2, 6));
        // The debt is paid: any yellow card goes, and any Draw Two.
        assert!(game.fits(ANN, game.card(BOB, "y1")));
    }

    #[test]
    fn whoever_does_not_answer_takes_all_the_cards() {
        let hands: [&[&str]; 3] = [&["r+2", "b1", "b2"], &["y+2", "y1"], &["y2", "y3"]];
        let mut game = game(&hands, "r7", &[]).with(Stack::Twos, true);
        game.put(ANN, "r+2").unwrap();
        assert_eq!(
            game.make(BOB, Move::Draw).unwrap(),
            [drew(BOB, 2), Event::Skipped { player: BOB }]
        );
        assert_eq!((game.turn(), game.owed()), (Some(CAT), 0));
        assert_eq!((game.cards_of(BOB), game.drawn()), (4, None));
    }

    #[test]
    fn a_turn_that_ran_out_takes_the_cards_and_leaving_drops_them() {
        let hands: [&[&str]; 3] = [&["r+2", "b1", "b2"], &["y+2", "y1"], &["y2", "y3"]];
        let start = game(&hands, "r7", &[]).with(Stack::Twos, true);
        let mut slow = start.clone();
        slow.put(ANN, "r+2").unwrap();
        assert_eq!(
            slow.time_out(&mut Rng::with_seed(1)),
            [Event::TimedOut { player: BOB }, drew(BOB, 2)]
        );
        assert_eq!((slow.turn(), slow.owed()), (Some(CAT), 0));

        let mut gone = start;
        gone.put(ANN, "r+2").unwrap();
        gone.make(BOB, Move::Leave).unwrap();
        assert_eq!((gone.turn(), gone.owed()), (Some(CAT), 0));
        assert_eq!(gone.cards_of(CAT), 2);
    }

    #[test]
    fn a_draw_four_answers_only_where_that_was_chosen() {
        let hands: [&[&str]; 3] = [
            &["r+2", "b1", "b2"],
            &["w4", "r1", "r2"],
            &["w4", "g+2", "g1"],
        ];
        let start = game(&hands, "r7", &[]);
        for stack in [Stack::Never, Stack::Twos] {
            let mut game = start.clone().with(stack, true);
            game.put(ANN, "r+2").unwrap();
            assert_eq!((game.turn(), game.cards_of(BOB)), (Some(CAT), 5));
        }

        let mut game = start.with(Stack::Any, true);
        game.put(ANN, "r+2").unwrap();
        // As an answer it goes even with a card of the colour in hand.
        game.put_as(BOB, "w4", Some(Color::Green)).unwrap();
        assert_eq!((game.turn(), game.owed()), (Some(CAT), 6));
        assert_eq!(
            game.put(CAT, "g+2"),
            Err(Refused::DoesNotFit),
            "a Draw Four is answered only with a Draw Four"
        );
        let events = game.put_as(CAT, "w4", Some(Color::Blue)).unwrap();
        assert_eq!(events[1], drew(ANN, 10));
        assert_eq!(game.turn(), Some(BOB));
    }

    #[test]
    fn by_the_classic_rules_nobody_answers() {
        let hands: [&[&str]; 3] = [&["r+2", "b1", "b2"], &["y+2", "y1"], &["y2", "y3"]];
        let mut game = game(&hands, "r7", &[]);
        game.put(ANN, "r+2").unwrap();
        assert_eq!((game.turn(), game.cards_of(BOB)), (Some(CAT), 4));
    }

    #[test]
    fn the_others_play_on_to_the_last_one() {
        let hands: [&[&str]; 4] = [&["r1"], &["r2", "y1"], &["r3"], &["b1", "b2"]];
        let mut game = game(&hands, "r7", &["g1", "g2", "g3"]).with(Stack::Twos, true);
        let events = game.put(ANN, "r1").unwrap();
        assert_eq!(events[1..], [finished(ANN, 1)]);
        assert!(!game.is_over() && !game.is_playing(ANN));
        assert_eq!(game.make(ANN, Move::Leave), Err(Refused::NotPlaying));
        game.put(BOB, "r2").unwrap();
        assert_eq!(
            game.make(ANN, Move::Catch { player: BOB }),
            Err(Refused::NotPlaying)
        );
        assert_eq!(game.put(CAT, "r3").unwrap()[1..], [finished(CAT, 2)]);
        assert_eq!(game.turn(), Some(4));
        game.make(4, Move::Draw).unwrap();
        assert_eq!(game.turn(), Some(BOB), "Ann has nothing to play with");
        game.make(BOB, Move::Leave).unwrap();
        assert_eq!((game.is_over(), game.turn()), (true, None));
        assert_eq!(
            game.places(),
            [
                (1, ANN, Some(0)),
                (2, CAT, Some(0)),
                (3, 4, Some(3)),
                (4, BOB, None)
            ]
        );
    }

    #[test]
    fn the_last_card_works_for_those_who_play_on() {
        let hands: [&[&str]; 3] = [&["r+2"], &["y+2", "y1"], &["y2", "y3"]];
        let mut two = game(&hands, "r7", &[]).with(Stack::Twos, true);
        assert_eq!(two.put(ANN, "r+2").unwrap()[1..], [finished(ANN, 1)]);
        assert_eq!((two.turn(), two.owed()), (Some(BOB), 2));
        // Past Ann, who is done, it goes round between the two others.
        two.put(BOB, "y+2").unwrap();
        assert_eq!((two.turn(), two.cards_of(CAT)), (Some(BOB), 6));

        let hands: [&[&str]; 3] = [&["rs"], &["y1", "y2"], &["y3", "y4"]];
        let mut skip = game(&hands, "r7", &[]).with(Stack::Twos, true);
        skip.put(ANN, "rs").unwrap();
        assert_eq!(skip.turn(), Some(CAT));

        let hands: [&[&str]; 3] = [&["rr"], &["y1", "yr"], &["y3", "y4"]];
        let mut reverse = game(&hands, "r7", &[]).with(Stack::Twos, true);
        reverse.put(ANN, "rr").unwrap();
        assert_eq!(reverse.turn(), Some(CAT));
        // Only two are left: from now on a Reverse is a Skip.
        reverse.time_out(&mut Rng::with_seed(1));
        reverse.color = Color::Yellow;
        reverse.put(BOB, "yr").unwrap();
        assert_eq!(reverse.turn(), Some(BOB));
    }

    #[test]
    fn with_two_players_the_first_without_cards_ends_the_game() {
        let mut game = game(&[&["r+2"], &["y+2", "y1"]], "r7", &[]).with(Stack::Twos, true);
        let events = game.put(ANN, "r+2").unwrap();
        assert_eq!(events[1..], [finished(ANN, 1), drew(BOB, 2)]);
        assert!(game.is_over());
        assert_eq!(game.places(), [(1, ANN, Some(0)), (2, BOB, Some(4))]);
    }

    #[test]
    fn whoever_is_late_sits_down_and_plays_after_everybody() {
        for (clockwise, seated) in [(true, [9, ANN, BOB]), (false, [ANN, 9, BOB])] {
            let hands: [&[&str]; 2] = [&["b1", "b2"], &["y1", "y2"]];
            let mut game = game(&hands, "r7", &[]);
            game.clockwise = clockwise;
            assert!(game.may_join(9) && !game.may_join(ANN));
            let events = game.join(9, &mut Rng::with_seed(1)).unwrap();
            assert_eq!(events, [Event::Joined { player: 9 }, drew(9, 7)]);
            assert_eq!((game.turn(), game.cards_of(9)), (Some(ANN), 7));
            let seats: Vec<u64> = game.players().iter().map(|one| one.id).collect();
            assert_eq!(seats, seated);
            let turns: Vec<u64> = (0..3)
                .map(|_| {
                    let turn = game.turn().unwrap();
                    game.time_out(&mut Rng::with_seed(1));
                    turn
                })
                .collect();
            assert_eq!(turns, [ANN, BOB, 9]);
            check(&game);
        }
    }

    #[test]
    fn it_is_too_late_to_sit_down() {
        let mut rng = Rng::with_seed(1);
        let refused = Err(Refused::CannotJoin);
        let hands: [&[&str]; 3] = [&["r1"], &["y1", "y2"], &["y3", "y4"]];

        let mut left = game(&hands, "r7", &[]);
        left.make(BOB, Move::Leave).unwrap();
        assert_eq!(left.join(BOB, &mut rng), refused, "Bob gave the game up");

        let mut one_done = game(&hands, "r7", &[]).with(Stack::Twos, true);
        one_done.put(ANN, "r1").unwrap();
        assert_eq!(one_done.join(9, &mut rng), refused, "somebody has finished");

        let mut full = Game::deal(friends(10), Rules::default(), &mut rng);
        assert_eq!(full.join(11, &mut rng), refused, "ten are playing");

        let mut few = game(&hands, "r7", &[]);
        let six = few.deck.split_off(few.deck.len() - 6);
        few.players[1].hand.append(&mut few.deck);
        few.deck = six;
        assert_eq!(
            few.join(9, &mut rng),
            refused,
            "there are six cards to take"
        );
        few.pile.insert(0, few.players[1].hand.pop().unwrap());
        few.join(9, &mut rng).unwrap();
        assert_eq!(few.cards_of(9), 7);
    }

    #[test]
    fn a_game_saved_before_there_was_a_choice_goes_on_as_it_began() {
        let hands: [&[&str]; 2] = [&["r+2", "b1", "b2"], &["y+2", "y1"]];
        let mut saved = serde_json::to_value(game(&hands, "r7", &[])).unwrap();
        for new in ["rules", "owed", "over"] {
            saved.as_object_mut().unwrap().remove(new);
        }
        saved["winner"] = serde_json::Value::Null;
        for player in saved["players"].as_array_mut().unwrap() {
            player.as_object_mut().unwrap().remove("place");
        }
        let mut game: Game = serde_json::from_value(saved).unwrap();
        assert_eq!(game.rules(), Rules::CLASSIC);
        game.put(ANN, "r+2").unwrap();
        assert_eq!((game.turn(), game.cards_of(BOB)), (Some(ANN), 4));
    }

    /// Every card is in exactly one place and the turn is somebody's.
    fn check(game: &Game) {
        let mut cards: Vec<Card> = game.deck.clone();
        cards.extend(&game.pile);
        cards.extend(game.players.iter().flat_map(|player| &player.hand));
        cards.sort();
        assert_eq!(cards, new_deck());
        if let Some(turn) = game.turn() {
            let seat = game.seat(turn).expect("the turn is of one who plays");
            let owed = game.owed == 0 || !game.playable(turn).is_empty();
            assert!(owed, "{seat} has to take the cards, and is asked");
            let empty = |one: &&super::Player| one.hand.is_empty() && game.is_playing(one.id);
            assert_eq!(game.players.iter().find(empty), None);
        }
        assert!(game.playable(game.players[game.turn].id).len() <= 108);
        let forgot = game.forgot();
        for (place, id) in forgot.iter().enumerate() {
            let seat = game.seat(*id).expect("only those who play forget");
            let player = &game.players[seat];
            assert_eq!((player.hand.len(), player.called), (1, false));
            assert!(!forgot[..place].contains(id), "{id} is named twice");
        }
    }

    fn some_move(game: &Game, player: u64, rng: &mut Rng) -> Move {
        let playable = game.playable(player);
        let forgot = game.forgot();
        match rng.u8(..100) {
            0 => Move::Leave,
            1..=5 if !forgot.is_empty() => Move::Catch {
                player: forgot[rng.usize(..forgot.len())],
            },
            1..=9 => Move::Catch {
                player: rng.u64(1..=10),
            },
            10..=19 => Move::Uno,
            20..=29 => Move::Play {
                card: Card::try_from(rng.u8(..108)).unwrap(),
                color: rng.bool().then(|| COLORS[rng.usize(..4)]),
            },
            _ if !playable.is_empty() => Move::Play {
                card: playable[rng.usize(..playable.len())],
                color: Some(COLORS[rng.usize(..4)]),
            },
            _ if game.drawn().is_some() => Move::Pass,
            _ => Move::Draw,
        }
    }

    #[test]
    fn random_games_keep_all_cards_and_end() {
        // How often several had forgotten at once, and one of them was caught
        // or remembered.
        let (mut caught, mut remembered) = (0, 0);
        for seed in 0..300 {
            let mut rng = Rng::with_seed(seed);
            let players = 2 + seed % 9;
            let rules = Rules {
                stack: [Stack::Never, Stack::Twos, Stack::Any][rng.usize(..3)],
                to_last: rng.bool(),
            };
            let mut game = Game::deal(friends(players), rules, &mut rng);
            let mut steps = 0;
            while let Some(turn) = game.turn() {
                steps += 1;
                assert!(steps < 20_000, "game {seed} does not end");
                match rng.u8(..50) {
                    0 => drop(game.time_out(&mut rng)),
                    1 => {
                        let late = rng.u64(1..=12);
                        let may = game.may_join(late);
                        assert_eq!(game.join(late, &mut rng).is_ok(), may);
                    }
                    _ => {
                        // Mostly whoever's turn it is, now and then anybody.
                        let player = if rng.u8(..5) == 0 {
                            rng.u64(1..=players)
                        } else {
                            turn
                        };
                        let action = some_move(&game, player, &mut rng);
                        let before = game.clone();
                        if game.act(player, action, &mut rng).is_err() {
                            assert_eq!(game, before, "a refused move changed the game");
                        } else if before.forgot().len() > 1 {
                            let one_less = game.forgot().len() + 1 == before.forgot().len();
                            match action {
                                Move::Catch { .. } => caught += usize::from(one_less),
                                Move::Uno => remembered += usize::from(one_less),
                                _ => {}
                            }
                        }
                    }
                }
                check(&game);
            }
            let places = game.places();
            assert_eq!(places.len(), game.players.len());
            assert_eq!(places[0].0, 1);
            let with_cards = places
                .iter()
                .filter(|(_, _, left)| left.is_some_and(|left| left > 0));
            assert!(
                !rules.to_last || with_cards.count() <= 1,
                "{seed}: {places:?}"
            );
        }
        assert!(caught > 50 && remembered > 50, "{caught}, {remembered}");
    }
}
