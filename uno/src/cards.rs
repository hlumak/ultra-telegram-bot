//! The deck: 108 cards, each known by its place in a new one.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Red,
    Yellow,
    Green,
    Blue,
}

pub const COLORS: [Color; 4] = [Color::Red, Color::Yellow, Color::Green, Color::Blue];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Number(u8),
    Skip,
    Reverse,
    DrawTwo,
    Wild,
    WildDrawFour,
}

/// How many cards of one colour there are.
const SUIT: u8 = 25;
const WILDS: u8 = 100;
const WILD_DRAW_FOURS: u8 = 104;
pub const DECK: u8 = 108;

/// A card, as its place in a new deck: first the four colours, each with one
/// 0, two each of 1 to 9, two Skips, two Reverses and two Draw Twos, then four
/// Wilds and four Wild Draw Fours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct Card(u8);

impl Card {
    /// `None` for a Wild and a Wild Draw Four.
    #[must_use]
    pub fn color(self) -> Option<Color> {
        COLORS.get(usize::from(self.0 / SUIT)).copied()
    }

    #[must_use]
    pub fn face(self) -> Face {
        match self.0 {
            WILD_DRAW_FOURS.. => Face::WildDrawFour,
            WILDS.. => Face::Wild,
            place => match place % SUIT {
                0 => Face::Number(0),
                place @ 1..=18 => Face::Number(place.div_ceil(2)),
                19 | 20 => Face::Skip,
                21 | 22 => Face::Reverse,
                _ => Face::DrawTwo,
            },
        }
    }
}

/// All the cards, in the order of a new deck.
#[must_use]
pub fn new_deck() -> Vec<Card> {
    (0..DECK).map(Card).collect()
}

impl TryFrom<u8> for Card {
    type Error = String;

    fn try_from(place: u8) -> Result<Self, String> {
        if place < DECK {
            Ok(Self(place))
        } else {
            Err(format!("there is no card {place}"))
        }
    }
}

impl From<Card> for u8 {
    fn from(card: Card) -> Self {
        card.0
    }
}

#[cfg(test)]
mod tests {
    use super::{COLORS, Card, Face, new_deck};

    fn count(wanted: impl Fn(&Card) -> bool) -> usize {
        new_deck().into_iter().filter(wanted).count()
    }

    #[test]
    fn the_deck_is_the_official_one() {
        assert_eq!(new_deck().len(), 108);
        for color in COLORS {
            let of = |face| count(|card| card.color() == Some(color) && card.face() == face);
            assert_eq!(of(Face::Number(0)), 1, "{color:?}");
            for number in 1..=9 {
                assert_eq!(of(Face::Number(number)), 2, "{color:?} {number}");
            }
            for face in [Face::Skip, Face::Reverse, Face::DrawTwo] {
                assert_eq!(of(face), 2, "{color:?} {face:?}");
            }
            assert_eq!(count(|card| card.color() == Some(color)), 25);
        }
        for face in [Face::Wild, Face::WildDrawFour] {
            assert_eq!(count(|card| card.face() == face), 4);
            assert_eq!(
                count(|card| card.face() == face && card.color().is_some()),
                0
            );
        }
    }

    #[test]
    fn there_is_no_card_past_the_deck() {
        assert!(Card::try_from(107).is_ok());
        assert!(Card::try_from(108).is_err());
        assert!(Card::try_from(255).is_err());
    }
}
