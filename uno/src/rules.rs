//! The rules of the game. No clock and no network here: whoever runs the
//! game says when a turn has run out.

use fastrand::Rng;
use serde::{Deserialize, Serialize};

use crate::cards::{Card, Color, Face, new_deck};

pub const FEWEST_PLAYERS: usize = 2;
pub const MOST_PLAYERS: usize = 10;
const HAND: usize = 7;
/// Turns missed in a row that put a player out of the game.
const MISSES: u8 = 2;
/// What being caught without "УНО!" costs.
const CAUGHT: usize = 2;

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
}

impl Player {
    #[must_use]
    pub fn is_out(&self) -> bool {
        self.out.is_some()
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
    /// Who has one card left and did not say so.
    exposed: Option<u64>,
    winner: Option<u64>,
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
}

/// What a move led to, in the order it happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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
    Won {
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
    pub fn deal(players: Vec<u64>, rng: &mut Rng) -> Self {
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
            exposed: None,
            winner: None,
        }
    }

    /// Makes the move of `player`. A move that is refused changes nothing.
    ///
    /// # Errors
    /// Says why the move is refused.
    pub fn act(&mut self, player: u64, action: Move, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        if self.winner.is_some() {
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

    /// The time of the current turn ran out: the player draws a card and the
    /// turn passes, or they are out of the game when it is not the first time.
    pub fn time_out(&mut self, rng: &mut Rng) -> Vec<Event> {
        if self.winner.is_some() {
            return Vec::new();
        }
        let seat = self.turn;
        let player = self.players[seat].id;
        let mut events = vec![Event::TimedOut { player }];
        self.exposed = None;
        self.players[seat].missed += 1;
        if self.players[seat].missed >= MISSES {
            events.extend(self.leave(seat));
            return events;
        }
        if self.drawn.is_none() {
            self.give(seat, 1, &mut events, rng);
        }
        self.end_turn(self.after(seat));
        events
    }

    /// Whether `card` goes on the pile now, from the hand of `player`.
    #[must_use]
    pub fn fits(&self, player: u64, card: Card) -> bool {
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
        self.winner.is_none() && self.exposed == Some(player)
    }

    /// The players from first to last: the place, who took it and the cards
    /// they have left, or `None` when they left the game.
    #[must_use]
    pub fn places(&self) -> Vec<(u32, u64, Option<u32>)> {
        let left = |player: &Player| u32::try_from(player.hand.len()).unwrap_or(u32::MAX);
        let mut order: Vec<&Player> = self.players.iter().collect();
        order.sort_by_key(|player| match player.out {
            // Who left first is the last.
            Some(before) => (2, u32::MAX - before),
            None if self.winner == Some(player.id) => (0, 0),
            None => (1, left(player)),
        });

        let mut places: Vec<(u32, u64, Option<u32>)> = Vec::with_capacity(order.len());
        for (place, player) in (1..).zip(order) {
            let cards = (!player.is_out()).then(|| left(player));
            let shared = places.last().filter(|(_, before, theirs)| {
                cards.is_some() && *theirs == cards && self.winner != Some(*before)
            });
            let place = shared.map_or(place, |(place, _, _)| *place);
            places.push((place, player.id, cards));
        }
        places
    }

    #[must_use]
    pub fn players(&self) -> &[Player] {
        &self.players
    }

    #[must_use]
    pub fn is_playing(&self, player: u64) -> bool {
        self.winner.is_none() && self.seat(player).is_some()
    }

    /// Whose turn it is; `None` once the game is over.
    #[must_use]
    pub fn turn(&self) -> Option<u64> {
        (self.winner.is_none()).then(|| self.players[self.turn].id)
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

    #[must_use]
    pub fn exposed(&self) -> Option<u64> {
        self.exposed
    }

    #[must_use]
    pub fn winner(&self) -> Option<u64> {
        self.winner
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

        self.exposed = None;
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

        let next = self.after(seat);
        let (cards, skips) = match card.face() {
            Face::Number(_) | Face::Wild => (0, false),
            Face::Skip => (0, true),
            Face::DrawTwo => (2, true),
            Face::WildDrawFour => (4, true),
            // Between two players, turning around means the same one again.
            Face::Reverse if self.playing() == 2 => (0, true),
            Face::Reverse => {
                self.clockwise = !self.clockwise;
                events.push(Event::Reversed);
                (0, false)
            }
        };
        if cards > 0 {
            self.give(next, cards, &mut events, rng);
        }
        if left == 0 {
            self.winner = Some(player);
            events.push(Event::Won { player });
            return Ok(events);
        }
        if left == 1 && !self.players[seat].called {
            self.exposed = Some(player);
        }
        if skips {
            let player = self.players[next].id;
            events.push(Event::Skipped { player });
            self.end_turn(self.after(next));
        } else {
            // Not `next`: a Reverse has just changed who that is.
            self.end_turn(self.after(seat));
        }
        Ok(events)
    }

    fn draw(&mut self, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        if self.drawn.is_some() {
            return Err(Refused::AlreadyDrew);
        }
        let seat = self.turn;
        self.exposed = None;
        self.players[seat].missed = 0;
        let mut events = Vec::new();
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
        if self.exposed == Some(player) {
            self.exposed = None;
        }
        Ok(vec![Event::Called { player }])
    }

    fn catch(&mut self, player: u64, by: usize, rng: &mut Rng) -> Result<Vec<Event>, Refused> {
        let by = self.players[by].id;
        let seat = (self.seat(player))
            .filter(|_| self.exposed == Some(player) && player != by)
            .ok_or(Refused::NobodyToCatch)?;
        self.exposed = None;
        let mut events = vec![Event::Caught { player, by }];
        self.give(seat, CAUGHT, &mut events, rng);
        Ok(events)
    }

    /// Takes a player out of the game; their cards go under the deck.
    fn leave(&mut self, seat: usize) -> Vec<Event> {
        let gone = self.players.iter().filter(|one| one.is_out()).count();
        let next = self.after(seat);
        let player = &mut self.players[seat];
        player.out = u32::try_from(gone).ok();
        let hand = std::mem::take(&mut player.hand);
        let mut events = vec![Event::Out { player: player.id }];
        self.deck.splice(0..0, hand);
        if self.exposed == Some(self.players[seat].id) {
            self.exposed = None;
        }

        if self.playing() == 1 {
            let player = self.players[next].id;
            self.winner = Some(player);
            self.turn = next;
            self.drawn = None;
            events.push(Event::Won { player });
        } else if seat == self.turn {
            self.end_turn(next);
        }
        events
    }

    /// How many are still in the game.
    fn playing(&self) -> usize {
        self.players.iter().filter(|one| !one.is_out()).count()
    }

    /// Who comes after `seat`, past those who left.
    fn after(&self, seat: usize) -> usize {
        let count = self.players.len();
        let step = if self.clockwise { 1 } else { count - 1 };
        let mut next = (seat + step) % count;
        while self.players[next].is_out() && next != seat {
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
        events.push(Event::Drew {
            player: player.id,
            count: given.len(),
        });
        given.last().copied()
    }

    /// The place at the table of a player who is still in the game.
    fn seat(&self, player: u64) -> Option<usize> {
        (self.players.iter()).position(|one| one.id == player && !one.is_out())
    }
}

/// Games laid out by hand, for the tests.
#[cfg(test)]
pub(crate) mod staged {
    use super::{Game, Player};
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
            exposed: None,
            winner: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use fastrand::Rng;

    use super::staged::{game, is};
    use super::{Event, Game, Move, Refused};
    use crate::cards::{COLORS, Card, Color, Face, new_deck};

    /// The players of `game`, in the order of their turns.
    const ANN: u64 = 1;
    const BOB: u64 = 2;
    const CAT: u64 = 3;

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
            let game = Game::deal(friends(10), &mut Rng::with_seed(seed));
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
            .map(|seed| Game::deal(friends(3), &mut Rng::with_seed(seed)).turn())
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
                Event::Drew {
                    player: BOB,
                    count: 2
                },
                Event::Won { player: ANN }
            ]
        );
        assert_eq!((game.winner(), game.turn()), (Some(ANN), None));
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
        assert_eq!(game.exposed(), None);
        assert_eq!(
            game.make(BOB, Move::Catch { player: ANN }),
            Err(Refused::NobodyToCatch)
        );
    }

    #[test]
    fn uno_may_be_said_after_the_card_until_somebody_catches() {
        let mut game = game(&[&["r1", "b1"], &["y1", "y2"], &["y3"]], "r7", &[]);
        game.put(ANN, "r1").unwrap();
        assert_eq!(game.exposed(), Some(ANN));
        let mut caught = game.clone();

        game.make(ANN, Move::Uno).unwrap();
        assert_eq!(game.exposed(), None);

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
    fn nobody_is_caught_once_the_next_player_has_moved() {
        let mut game = game(&[&["r1", "b1"], &["r2", "y2", "y4"], &["y3"]], "r7", &[]);
        game.put(ANN, "r1").unwrap();
        game.put(BOB, "r2").unwrap();
        assert_eq!(
            game.make(CAT, Move::Catch { player: ANN }),
            Err(Refused::NobodyToCatch)
        );
        assert_eq!(game.make(ANN, Move::Uno), Err(Refused::NothingToCall));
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
            [Event::Out { player: CAT }, Event::Won { player: BOB }]
        );
        assert_eq!(
            game.places(),
            [(1, BOB, Some(2)), (2, CAT, None), (3, ANN, None)]
        );
    }

    /// Every card is in exactly one place and the turn is somebody's.
    fn check(game: &Game) {
        let mut cards: Vec<Card> = game.deck.clone();
        cards.extend(&game.pile);
        cards.extend(game.players.iter().flat_map(|player| &player.hand));
        cards.sort();
        assert_eq!(cards, new_deck());
        if let Some(turn) = game.turn() {
            assert!(game.seat(turn).is_some(), "the turn is of one who left");
        }
        assert!(game.playable(game.players[game.turn].id).len() <= 108);
    }

    fn some_move(game: &Game, player: u64, rng: &mut Rng) -> Move {
        let playable = game.playable(player);
        match rng.u8(..100) {
            0 => Move::Leave,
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
        for seed in 0..300 {
            let mut rng = Rng::with_seed(seed);
            let players = 2 + seed % 9;
            let mut game = Game::deal(friends(players), &mut rng);
            let mut steps = 0;
            while let Some(turn) = game.turn() {
                steps += 1;
                assert!(steps < 20_000, "game {seed} does not end");
                if rng.u8(..50) == 0 {
                    game.time_out(&mut rng);
                } else {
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
                    }
                }
                check(&game);
            }
            let places = game.places();
            assert_eq!(places.len(), usize::try_from(players).unwrap());
            assert_eq!((places[0].0, Some(places[0].1)), (1, game.winner()));
        }
    }
}
