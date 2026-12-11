//! Finds amounts of money in message text: a number next to a currency, as
//! people write them in a chat ("50 баксов", "$0,1", "2к грн", "0.1 btc").

/// The currencies the bot knows: it reads amounts in any of them and converts
/// into the ordinary ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Currency {
    Uah,
    Usd,
    Eur,
    Gbp,
    Pln,
    Btc,
    Eth,
    Ton,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Amount {
    pub value: f64,
    pub currency: Currency,
}

impl Currency {
    /// How many currencies there are.
    pub const COUNT: usize = 8;

    /// A coin rather than ordinary money: its numbers are read and shown differently.
    pub fn is_coin(self) -> bool {
        matches!(self, Self::Btc | Self::Eth | Self::Ton)
    }
}

/// A message can carry many amounts; more than this is noise in the chat.
const MAX_AMOUNTS: usize = 3;
/// Larger numbers are not money anyone in a chat means.
const LARGEST: f64 = 1e15;

const SIGNS: [(char, Currency); 5] = [
    ('$', Currency::Usd),
    ('€', Currency::Eur),
    ('£', Currency::Gbp),
    ('₴', Currency::Uah),
    ('₿', Currency::Btc),
];

/// Whole words that name a currency, in lower case.
const NAMES: [(&str, Currency); 31] = [
    ("usd", Currency::Usd),
    ("дол", Currency::Usd),
    ("долл", Currency::Usd),
    ("buck", Currency::Usd),
    ("bucks", Currency::Usd),
    ("uah", Currency::Uah),
    ("грн", Currency::Uah),
    ("eur", Currency::Eur),
    ("euro", Currency::Eur),
    ("euros", Currency::Eur),
    ("евро", Currency::Eur),
    ("євро", Currency::Eur),
    ("gbp", Currency::Gbp),
    ("pound", Currency::Gbp),
    ("pounds", Currency::Gbp),
    ("pln", Currency::Pln),
    ("zł", Currency::Pln),
    ("zl", Currency::Pln),
    ("btc", Currency::Btc),
    ("биток", Currency::Btc),
    ("біток", Currency::Btc),
    ("eth", Currency::Eth),
    ("ether", Currency::Eth),
    ("ethereum", Currency::Eth),
    ("эфир", Currency::Eth),
    ("эфира", Currency::Eth),
    ("эфиров", Currency::Eth),
    ("ефір", Currency::Eth),
    ("ефіра", Currency::Eth),
    ("ефірів", Currency::Eth),
    // Only the code: "5 тонн" is a weight.
    ("ton", Currency::Ton),
];

/// What the other names begin with, whatever ending the grammar adds:
/// "доллар" covers "доллара" and "долларов".
const NAME_STEMS: [(&str, Currency); 18] = [
    ("доллар", Currency::Usd),
    ("долар", Currency::Usd),
    ("dollar", Currency::Usd),
    ("бакс", Currency::Usd),
    ("грив", Currency::Uah),
    ("hryvn", Currency::Uah),
    ("фунт", Currency::Gbp),
    ("злот", Currency::Pln),
    ("zlot", Currency::Pln),
    ("złot", Currency::Pln),
    ("битк", Currency::Btc),
    ("бітк", Currency::Btc),
    ("bitcoin", Currency::Btc),
    ("эфириум", Currency::Eth),
    ("ефіріум", Currency::Eth),
    ("toncoin", Currency::Ton),
    ("тонкоин", Currency::Ton),
    ("тонкоїн", Currency::Ton),
];

/// "2к", "3кк": only right after the number, since "5 к нам" is not five thousand.
const SHORT_SCALES: [(&str, f64); 4] = [("к", 1e3), ("k", 1e3), ("кк", 1e6), ("kk", 1e6)];

/// Whole words for thousands and millions, after the number with or without a space.
const SCALES: [(&str, f64); 8] = [
    ("тыс", 1e3),
    ("тис", 1e3),
    ("млн", 1e6),
    ("лям", 1e6),
    ("ляма", 1e6),
    ("лямов", 1e6),
    ("лямів", 1e6),
    ("млрд", 1e9),
];

const SCALE_STEMS: [(&str, f64); 6] = [
    ("тысяч", 1e3),
    ("тисяч", 1e3),
    ("миллион", 1e6),
    ("мільйон", 1e6),
    ("миллиард", 1e9),
    ("мільярд", 1e9),
];

/// The amounts in `text`, in order, without repeats.
pub fn find(text: &str) -> Vec<Amount> {
    let mut amounts = Vec::new();
    // A cheap test first: almost no message in a chat has a number in it.
    if !text.bytes().any(|byte| byte.is_ascii_digit()) {
        return amounts;
    }

    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    // Where the last amount found ends: its currency sign is not the next one's.
    let mut taken = 0;

    while at < chars.len() && amounts.len() < MAX_AMOUNTS {
        let starts_number =
            chars[at].is_ascii_digit() && (at == 0 || !chars[at - 1].is_alphanumeric());
        if !starts_number {
            at += 1;
            continue;
        }

        let end = number_end(&chars, at);
        if let Some((amount, end)) = amount_at(&chars, at, end, taken) {
            if !amounts.contains(&amount) {
                amounts.push(amount);
            }
            at = end;
            taken = end;
        } else {
            at = end;
        }
    }
    amounts
}

/// The amount whose number is `chars[start..number_end]`, and where it ends.
fn amount_at(
    chars: &[char],
    start: usize,
    number_end: usize,
    taken: usize,
) -> Option<(Amount, usize)> {
    let (scale, scale_end) = scale_at(chars, number_end);
    let (currency, end) = match (
        sign_before(chars, start, taken),
        currency_at(chars, scale_end),
    ) {
        // "$50 usd" names its currency twice.
        (Some(sign), Some((name, end))) if sign == name => (sign, end),
        (Some(sign), _) => (sign, scale_end),
        (None, Some(found)) => found,
        (None, None) => return None,
    };

    let value = number(&chars[start..number_end], currency)? * scale;
    (value > 0.0 && value <= LARGEST).then_some((Amount { value, currency }, end))
}

/// Where the number that starts at `start` ends. It may hold a decimal part
/// and thousands set apart by dots, commas or spaces: "123 524.53", "1.000,5".
fn number_end(chars: &[char], start: usize) -> usize {
    let mut end = digits_end(chars, start);
    // Spaces only split whole thousands: "1 000", but not "2024 100".
    let mut spaced = end - start <= 3;

    loop {
        match chars.get(end) {
            Some('.' | ',') if chars.get(end + 1).is_some_and(char::is_ascii_digit) => {
                end = digits_end(chars, end + 1);
                spaced = false;
            }
            Some(&space) if spaced && is_space(space) && digits_end(chars, end + 1) == end + 4 => {
                end += 4;
            }
            _ => return end,
        }
    }
}

fn digits_end(chars: &[char], start: usize) -> usize {
    chars[start.min(chars.len())..]
        .iter()
        .position(|c| !c.is_ascii_digit())
        .map_or(chars.len(), |length| start + length)
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{202f}')
}

/// Reads the digits and separators of a number. A lone dot or comma before
/// exactly three digits is ambiguous: "1,000$" is a thousand dollars, yet
/// "1.234 btc" is a little over one coin.
fn number(raw: &[char], currency: Currency) -> Option<f64> {
    let text: String = raw.iter().filter(|c| !is_space(**c)).collect();
    let dots = text.matches('.').count();
    let commas = text.matches(',').count();

    let plain = match (dots, commas) {
        (0, 0) => text,
        (0, _) => one_separator(&text, ',', currency)?,
        (_, 0) => one_separator(&text, '.', currency)?,
        // With both, the one that comes last is the decimal point.
        _ => {
            let decimal = text.chars().rev().find(|c| matches!(c, '.' | ','))?;
            text.chars()
                .filter(|c| c.is_ascii_digit() || *c == decimal)
                .map(|c| if c == decimal { '.' } else { c })
                .collect()
        }
    };
    plain.parse().ok()
}

/// A number with only dots or only commas in it, as one Rust can parse.
fn one_separator(text: &str, separator: char, currency: Currency) -> Option<String> {
    let groups: Vec<&str> = text.split(separator).collect();
    let (first, rest) = groups.split_first()?;
    let thousands = match rest {
        [fraction] => fraction.len() == 3 && !currency.is_coin() && !first.starts_with('0'),
        _ => true,
    };

    if !thousands {
        return Some(text.replace(separator, "."));
    }
    let well_formed = first.len() <= 3 && rest.iter().all(|group| group.len() == 3);
    well_formed.then(|| groups.concat())
}

/// The currency sign right before the number at `start`, as in "$50" or "€ 50".
fn sign_before(chars: &[char], start: usize, taken: usize) -> Option<Currency> {
    let mut at = start;
    if at > taken && is_space(chars[at - 1]) {
        at -= 1;
    }
    if at > taken {
        sign(chars[at - 1])
    } else {
        None
    }
}

fn sign(c: char) -> Option<Currency> {
    SIGNS
        .iter()
        .find_map(|&(sign, currency)| (sign == c).then_some(currency))
}

/// The currency named at `at`, by a sign or a word, and where the name ends.
fn currency_at(chars: &[char], at: usize) -> Option<(Currency, usize)> {
    let at = skip_spaces(chars, at);
    if let Some(currency) = chars.get(at).copied().and_then(sign) {
        return Some((currency, at + 1));
    }

    let (word, end) = word_at(chars, at);
    let currency = lookup(&NAMES, &NAME_STEMS, &word)?;
    Some((currency, end))
}

/// What the number is multiplied by when "к", "тыс" or "млн" follows it at
/// `at`, and where that word ends. Without such a word: one, and `at`.
fn scale_at(chars: &[char], at: usize) -> (f64, usize) {
    let (word, end) = word_at(chars, at);
    let attached = SHORT_SCALES
        .iter()
        .find_map(|&(short, scale)| (short == word).then_some(scale))
        .or_else(|| lookup(&SCALES, &SCALE_STEMS, &word));
    if let Some(scale) = attached {
        return (scale, skip_dot(chars, end));
    }

    let spaced = skip_spaces(chars, at);
    let (word, end) = word_at(chars, spaced);
    match lookup(&SCALES, &SCALE_STEMS, &word) {
        Some(scale) => (scale, skip_dot(chars, end)),
        None => (1.0, at),
    }
}

/// What `word` stands for: one of the whole `words`, or anything that begins with one of the `stems`.
fn lookup<T: Copy>(words: &[(&str, T)], stems: &[(&str, T)], word: &str) -> Option<T> {
    let whole = words.iter().find(|(name, _)| *name == word);
    let stem = || stems.iter().find(|(stem, _)| word.starts_with(stem));
    whole.or_else(stem).map(|&(_, value)| value)
}

/// The letters at `at`, in lower case, and where they end.
fn word_at(chars: &[char], at: usize) -> (String, usize) {
    let rest = &chars[at.min(chars.len())..];
    let length = rest.iter().take_while(|c| c.is_alphabetic()).count();
    let word = rest[..length]
        .iter()
        .flat_map(|c| c.to_lowercase())
        .collect();
    (word, at + length)
}

fn skip_spaces(chars: &[char], at: usize) -> usize {
    at + chars[at.min(chars.len())..]
        .iter()
        .take_while(|c| is_space(**c))
        .count()
}

/// Steps over the dot of an abbreviation, as in "тис.".
fn skip_dot(chars: &[char], at: usize) -> usize {
    if chars.get(at) == Some(&'.') {
        at + 1
    } else {
        at
    }
}

#[cfg(test)]
mod tests {
    use super::Currency::{Btc, Eth, Eur, Gbp, Pln, Ton, Uah, Usd};
    use super::{Amount, Currency, find};

    fn amount(value: f64, currency: Currency) -> Amount {
        Amount { value, currency }
    }

    /// Every text must hold exactly the one amount next to it.
    fn assert_each(cases: &[(&str, f64, Currency)]) {
        for &(text, value, currency) in cases {
            assert_eq!(find(text), [amount(value, currency)], "{text:?}");
        }
    }

    #[test]
    fn a_number_followed_by_a_currency_word() {
        assert_each(&[
            ("50 долларов", 50.0, Usd),
            ("скинь 50 баксов пж", 50.0, Usd),
            ("5 dollars", 5.0, Usd),
            ("50 дол.", 50.0, Usd),
            ("7 доларів", 7.0, Usd),
            ("2000 грн", 2000.0, Uah),
            ("2000 гривень", 2000.0, Uah),
            ("15 гривен", 15.0, Uah),
            ("1 гривня", 1.0, Uah),
            ("100 евро", 100.0, Eur),
            ("100 євро", 100.0, Eur),
            ("20 фунтов", 20.0, Gbp),
            ("20 фунтів", 20.0, Gbp),
            ("300 злотых", 300.0, Pln),
            ("300 злотих", 300.0, Pln),
            ("300 zł", 300.0, Pln),
            ("2 битка", 2.0, Btc),
            ("1 биткоин", 1.0, Btc),
            ("1 біткоїн", 1.0, Btc),
            ("2 эфира", 2.0, Eth),
            ("2 ефіра", 2.0, Eth),
            ("3 тонкоина", 3.0, Ton),
        ]);
    }

    #[test]
    fn currency_codes_in_any_case_with_or_without_a_space() {
        assert_each(&[
            ("100 EUR", 100.0, Eur),
            ("100 Euro", 100.0, Eur),
            ("300 pln", 300.0, Pln),
            ("50usd", 50.0, Usd),
            ("50грн", 50.0, Uah),
            ("10 gbp", 10.0, Gbp),
            ("10 UAH", 10.0, Uah),
            ("3 eth", 3.0, Eth),
            ("5 ton", 5.0, Ton),
            ("5 TON", 5.0, Ton),
            ("1 btc", 1.0, Btc),
        ]);
    }

    #[test]
    fn a_currency_sign_on_either_side_of_the_number() {
        assert_each(&[
            ("50$", 50.0, Usd),
            ("50 $", 50.0, Usd),
            ("$50", 50.0, Usd),
            ("$ 50", 50.0, Usd),
            ("40€", 40.0, Eur),
            ("€40", 40.0, Eur),
            ("£20", 20.0, Gbp),
            ("₴100", 100.0, Uah),
            ("100₴", 100.0, Uah),
            ("₿2", 2.0, Btc),
        ]);
    }

    #[test]
    fn a_sign_before_and_a_code_after_are_one_amount() {
        assert_eq!(find("$50 usd"), [amount(50.0, Usd)]);
    }

    #[test]
    fn decimal_and_thousands_separators() {
        assert_each(&[
            ("0.1$", 0.1, Usd),
            ("$0,1", 0.1, Usd),
            ("2,5 грн", 2.5, Uah),
            ("2.50$", 2.5, Usd),
            ("123 524.53$", 123_524.53, Usd),
            ("123,524.53$", 123_524.53, Usd),
            ("1.000,50 €", 1000.5, Eur),
            ("1 000 000 грн", 1_000_000.0, Uah),
            ("50\u{a0}000 грн", 50_000.0, Uah),
            ("1.000.000 грн", 1_000_000.0, Uah),
        ]);
    }

    #[test]
    fn one_separator_before_three_digits_means_thousands_of_ordinary_money() {
        assert_each(&[
            ("1,000$", 1000.0, Usd),
            ("1.500 грн", 1500.0, Uah),
            ("12.345 грн", 12_345.0, Uah),
        ]);
    }

    #[test]
    fn one_separator_before_three_digits_is_a_fraction_of_a_coin() {
        assert_each(&[("1.234 btc", 1.234, Btc), ("0,005 btc", 0.005, Btc)]);
    }

    #[test]
    fn a_fraction_below_one_is_never_thousands() {
        assert_eq!(find("0.125$"), [amount(0.125, Usd)]);
    }

    #[test]
    fn thousands_and_millions_in_short() {
        assert_each(&[
            ("2к грн", 2000.0, Uah),
            ("2k usd", 2000.0, Usd),
            ("5k$", 5000.0, Usd),
            ("3кк грн", 3_000_000.0, Uah),
            ("5 тыс грн", 5000.0, Uah),
            ("10 тис. грн", 10_000.0, Uah),
            ("5 тысяч долларов", 5000.0, Usd),
            ("1.5 млн евро", 1_500_000.0, Eur),
            ("2 ляма баксов", 2_000_000.0, Usd),
            ("1 млрд грн", 1_000_000_000.0, Uah),
        ]);
    }

    #[test]
    fn a_year_before_the_amount_does_not_join_it() {
        assert_eq!(find("в 2024 100 долларов"), [amount(100.0, Usd)]);
    }

    #[test]
    fn several_amounts_come_in_order() {
        assert_eq!(
            find("50$ или 40€, а может 2000 грн"),
            [amount(50.0, Usd), amount(40.0, Eur), amount(2000.0, Uah)]
        );
    }

    #[test]
    fn a_sign_after_one_number_does_not_belong_to_the_next() {
        assert_eq!(find("50$ 100 грн"), [amount(50.0, Usd), amount(100.0, Uah)]);
    }

    #[test]
    fn a_repeated_amount_is_reported_once() {
        assert_eq!(find("50$ это 50$"), [amount(50.0, Usd)]);
    }

    #[test]
    fn no_more_than_three_amounts_per_message() {
        assert_eq!(
            find("1$ 2$ 3$ 4$ 5$"),
            [amount(1.0, Usd), amount(2.0, Usd), amount(3.0, Usd)]
        );
    }

    #[test]
    fn text_without_money_has_no_amounts() {
        for text in [
            "",
            "привет",
            "50",
            "в 2024 году",
            "доллар растёт",
            "$",
            "0 грн",
            "5 тонн",
            "5 тон",
            "5 tons",
            "5 долей",
            "50 европейцев",
            "5 эфирных масел",
            "5 ефірних олій",
            "5 тонко нарезанных ломтиков",
            "5 usdt",
            "2к",
            "2кг",
            "5 к нам",
            "iphone15 usd",
            "12.12.2026 грн",
        ] {
            assert_eq!(find(text), [], "{text:?}");
        }
    }
}
