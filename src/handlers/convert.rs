//! Answers a message that mentions money ("скинь 50 баксов") with what the
//! amount is worth in the other currencies.

use std::fmt::Write;

use anyhow::Result;
use frankenstein::methods::{AnswerCallbackQueryParams, DeleteMessageParams, SendMessageParams};
use frankenstein::types::{
    ButtonStyle, CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup,
    MaybeInaccessibleMessage, Message, ReplyMarkup,
};
use frankenstein::{AsyncTelegramApi, ParseMode};
use tracing::{debug, info, warn};

use crate::app::App;
use crate::money::{Amount, Currency};
use crate::rates::Table;
use crate::telegram::{Target, reply_to};
use crate::texts;

/// What the button under an answer sends back when pressed.
pub const REMOVE: &str = "remove";

/// The currencies every amount is shown in, in this order.
const SHOWN: [Currency; 5] = [
    Currency::Uah,
    Currency::Usd,
    Currency::Eur,
    Currency::Gbp,
    Currency::Pln,
];

/// A space that keeps a number and its currency on one line.
const NBSP: char = '\u{a0}';

/// Answers `message` with every amount in it converted.
pub async fn reply(app: &App, message: &Message, amounts: &[Amount]) -> Result<()> {
    let table = match app.rates.table().await {
        Ok(table) => table,
        // Nobody asked the bot anything, so there is no one to apologize to.
        Err(error) => {
            warn!("no rates to convert with: {error:#}");
            return Ok(());
        }
    };

    let target = Target::of(message);
    let button = InlineKeyboardButton::builder()
        .text(texts::REMOVE_BUTTON)
        .callback_data(REMOVE)
        .style(ButtonStyle::Danger)
        .build();
    let keyboard = InlineKeyboardMarkup::builder()
        .inline_keyboard(vec![vec![button]])
        .build();
    let params = SendMessageParams::builder()
        .chat_id(target.chat_id)
        .maybe_message_thread_id(target.thread_id)
        .text(render(amounts, &table))
        .parse_mode(ParseMode::Html)
        // The answer was not asked for: it should not ring anyone's phone.
        .disable_notification(true)
        .reply_parameters(reply_to(message))
        .reply_markup(ReplyMarkup::InlineKeyboardMarkup(keyboard))
        .build();
    app.bot.send_message(&params).await?;

    debug!(chat = target.chat_id, amounts = amounts.len(), "converted");
    Ok(())
}

/// The button under an answer was pressed: takes the answer away.
pub async fn remove(app: &App, query: &CallbackQuery) -> Result<()> {
    let answer = match (&query.message, query.data.as_deref()) {
        (Some(MaybeInaccessibleMessage::Message(message)), Some(REMOVE)) => {
            Some((message.chat.id, message.message_id))
        }
        (Some(MaybeInaccessibleMessage::InaccessibleMessage(message)), Some(REMOVE)) => {
            Some((message.chat.id, message.message_id))
        }
        _ => None,
    };

    let mut problem = None;
    if let Some((chat_id, message_id)) = answer {
        let params = DeleteMessageParams::builder()
            .chat_id(chat_id)
            .message_id(message_id)
            .build();
        // Telegram lets a bot delete its messages for two days only.
        if let Err(error) = app.bot.delete_message(&params).await {
            info!(chat = chat_id, "could not remove an answer: {error}");
            problem = Some(texts::CANNOT_REMOVE);
        }
    }

    // Always answered, or the button keeps spinning for the one who pressed it.
    let params = AnswerCallbackQueryParams::builder()
        .callback_query_id(&query.id)
        .maybe_text(problem)
        .build();
    app.bot.answer_callback_query(&params).await?;
    Ok(())
}

/// The text of an answer, in Telegram's HTML: for each amount, a line with
/// the amount itself and a line per currency it converts into.
fn render(amounts: &[Amount], table: &Table) -> String {
    let blocks: Vec<String> = amounts
        .iter()
        .map(|&amount| {
            let written = if amount.currency.is_coin() {
                coins(amount.value)
            } else {
                money(amount.value, false)
            };
            let mut block = format!(
                "{} <b>{written}{NBSP}{}</b>",
                badge(amount.currency),
                unit(amount.currency)
            );
            for currency in SHOWN {
                if currency != amount.currency {
                    let worth = money(table.convert(amount, currency), true);
                    let (badge, unit) = (badge(currency), unit(currency));
                    // Writing into a `String` cannot fail.
                    let _ = write!(block, "\n{badge} {worth}{NBSP}{unit}");
                }
            }
            block
        })
        .collect();
    blocks.join("\n\n")
}

/// The picture a line about the currency starts with.
fn badge(currency: Currency) -> &'static str {
    match currency {
        Currency::Uah => "🇺🇦",
        Currency::Usd => "🇺🇸",
        Currency::Eur => "🇪🇺",
        Currency::Gbp => "🇬🇧",
        Currency::Pln => "🇵🇱",
        Currency::Btc | Currency::Eth | Currency::Ton => "🪙",
    }
}

/// What follows a number of the currency.
fn unit(currency: Currency) -> &'static str {
    match currency {
        Currency::Uah => "₴",
        Currency::Usd => "$",
        Currency::Eur => "€",
        Currency::Gbp => "£",
        Currency::Pln => "zł",
        Currency::Btc => "BTC",
        Currency::Eth => "ETH",
        Currency::Ton => "TON",
    }
}

/// A sum of ordinary money: "46.36", "200" rather than "200.00", "2 262".
/// With `rounded`, cents are dropped from a thousand up, where they are noise.
fn money(value: f64, rounded: bool) -> String {
    let text = format!("{value:.2}");
    let (whole, cents) = text.split_once('.').unwrap_or((&text, "00"));

    if whole == "0" && cents == "00" {
        first_digits(value)
    } else if rounded && whole.len() > 3 {
        grouped(&format!("{value:.0}"))
    } else if cents == "00" {
        grouped(whole)
    } else {
        format!("{}.{cents}", grouped(whole))
    }
}

/// An amount of a coin: as many digits as it has, to a hundred-millionth.
fn coins(value: f64) -> String {
    let text = format!("{value:.8}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    match text.split_once('.') {
        Some((whole, fraction)) => format!("{}.{fraction}", grouped(whole)),
        None if text == "0" => first_digits(value),
        None => grouped(text),
    }
}

/// A number too small for cents, by its first two digits that say anything: "0.00025".
fn first_digits(value: f64) -> String {
    let text = format!("{value:.12}");
    let fraction = text.split_once('.').map_or("", |(_, fraction)| fraction);
    let Some(zeros) = fraction.find(|digit| digit != '0') else {
        return "0".to_owned();
    };
    let precision = zeros + 2;
    format!("{value:.precision$}")
        .trim_end_matches('0')
        .to_owned()
}

/// Sets the thousands of a whole number apart: "1234567" becomes "1 234 567".
fn grouped(digits: &str) -> String {
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(NBSP);
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use frankenstein::types::CallbackQuery;

    use super::{REMOVE, render};
    use crate::money::Currency::{Btc, Eth, Ton, Uah, Usd};
    use crate::money::{Amount, Currency};
    use crate::rates::Table;
    use crate::testing::{
        DONE, DOWN, NOTHING, RATES, SENT, app, body, group_message, method, serve,
    };
    use crate::texts;

    /// The answer to `amounts` at the test rates. In the expected texts of
    /// these tests `_` stands for a space that does not break the line.
    fn answer(amounts: &[(f64, Currency)]) -> String {
        let amounts: Vec<Amount> = amounts
            .iter()
            .map(|&(value, currency)| Amount { value, currency })
            .collect();
        render(&amounts, &Table::from_reply(RATES).unwrap()).replace('\u{a0}', "_")
    }

    /// A press of the button under the bot's message 9 in the group -100.
    fn press(data: &str) -> CallbackQuery {
        serde_json::from_str(&format!(
            r#"{{"id":"press-1","from":{{"id":6,"is_bot":false,"first_name":"Bob"}},
                "chat_instance":"1","data":"{data}","message":{{"message_id":9,
                "date":1700000000,"chat":{{"id":-100,"type":"supergroup","title":"Group"}}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn dollars_are_shown_in_the_four_other_currencies() {
        assert_eq!(
            answer(&[(50.0, Usd)]),
            "🇺🇸 <b>50_$</b>\n🇺🇦 2_000_₴\n🇪🇺 40_€\n🇬🇧 25_£\n🇵🇱 200_zł"
        );
    }

    #[test]
    fn the_currency_of_the_amount_is_not_repeated_below_it() {
        assert_eq!(
            answer(&[(100.0, Uah)]),
            "🇺🇦 <b>100_₴</b>\n🇺🇸 2.50_$\n🇪🇺 2_€\n🇬🇧 1.25_£\n🇵🇱 10_zł"
        );
    }

    #[test]
    fn a_coin_is_shown_in_all_five_currencies() {
        assert_eq!(
            answer(&[(0.1, Btc)]),
            "🪙 <b>0.1_BTC</b>\n🇺🇦 200_000_₴\n🇺🇸 5_000_$\n🇪🇺 4_000_€\n🇬🇧 2_500_£\n🇵🇱 20_000_zł"
        );
    }

    #[test]
    fn sums_from_a_thousand_up_lose_their_cents() {
        assert_eq!(
            answer(&[(1234.56, Usd)]),
            "🇺🇸 <b>1_234.56_$</b>\n🇺🇦 49_382_₴\n🇪🇺 987.65_€\n🇬🇧 617.28_£\n🇵🇱 4_938_zł"
        );
    }

    #[test]
    fn a_sum_that_rounds_up_to_a_thousand_is_a_thousand() {
        assert_eq!(
            answer(&[(499.998, Usd)]),
            "🇺🇸 <b>500_$</b>\n🇺🇦 20_000_₴\n🇪🇺 400_€\n🇬🇧 250_£\n🇵🇱 2_000_zł"
        );
    }

    #[test]
    fn sums_under_a_cent_keep_their_first_digits() {
        assert_eq!(
            answer(&[(0.02, Uah)]),
            "🇺🇦 <b>0.02_₴</b>\n🇺🇸 0.0005_$\n🇪🇺 0.0004_€\n🇬🇧 0.00025_£\n🇵🇱 0.002_zł"
        );
    }

    #[test]
    fn coins_are_written_without_trailing_zeros() {
        assert!(answer(&[(1.234, Btc)]).starts_with("🪙 <b>1.234_BTC</b>\n"));
        assert!(answer(&[(2.0, Eth)]).starts_with("🪙 <b>2_ETH</b>\n"));
        assert!(answer(&[(1500.0, Ton)]).starts_with("🪙 <b>1_500_TON</b>\n"));
        assert!(answer(&[(0.000_000_12, Btc)]).starts_with("🪙 <b>0.00000012_BTC</b>\n"));
    }

    #[test]
    fn several_amounts_are_set_apart_by_an_empty_line() {
        assert_eq!(
            answer(&[(50.0, Usd), (100.0, Uah)]),
            "🇺🇸 <b>50_$</b>\n🇺🇦 2_000_₴\n🇪🇺 40_€\n🇬🇧 25_£\n🇵🇱 200_zł\n\n\
             🇺🇦 <b>100_₴</b>\n🇺🇸 2.50_$\n🇪🇺 2_€\n🇬🇧 1.25_£\n🇵🇱 10_zł"
        );
    }

    #[tokio::test]
    async fn a_message_with_money_is_answered_quietly_with_a_button_to_remove_the_answer() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![(200, RATES)]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("скинь 50 баксов пж")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "sendMessage");
        let sent = body(&requests[0]);
        assert_eq!(sent["chat_id"], -100);
        assert_eq!(
            sent["text"],
            "🇺🇸 <b>50\u{a0}$</b>\n🇺🇦 2\u{a0}000\u{a0}₴\n🇪🇺 40\u{a0}€\n🇬🇧 25\u{a0}£\n🇵🇱 200\u{a0}zł"
        );
        assert_eq!(sent["parse_mode"], "HTML");
        assert_eq!(sent["reply_parameters"]["message_id"], 7);
        assert_eq!(sent["disable_notification"], true);
        let buttons = &sent["reply_markup"]["inline_keyboard"];
        assert_eq!(buttons[0][0]["callback_data"], REMOVE);
        assert_eq!(buttons[0][0]["style"], "danger", "the button is red");
        assert_eq!(buttons[0].as_array().unwrap().len(), 1);
        assert_eq!(buttons.as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_message_without_money_is_not_answered() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![(200, RATES)]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("в 2024 году было 50 человек"))
            .await;

        assert_eq!(telegram.requests(), NOTHING);
        assert_eq!(
            rates.requests(),
            NOTHING,
            "rates are fetched only when needed"
        );
    }

    #[tokio::test]
    async fn without_rates_the_bot_keeps_silent() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![DOWN]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("50 баксов")).await;

        assert_eq!(rates.requests().len(), 1);
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn pressing_the_button_removes_the_answer() {
        let telegram = serve(vec![DONE, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle_callback(press(REMOVE)).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[0]), "deleteMessage");
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(body(&requests[0])["message_id"], 9);
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert_eq!(body(&requests[1])["callback_query_id"], "press-1");
        assert!(body(&requests[1])["text"].is_null());
    }

    #[tokio::test]
    async fn an_answer_telegram_will_not_remove_is_explained_to_the_one_who_pressed() {
        const TOO_OLD: (u16, &str) = (
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: message can't be deleted"}"#,
        );
        let telegram = serve(vec![TOO_OLD, DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle_callback(press(REMOVE)).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(method(&requests[1]), "answerCallbackQuery");
        assert_eq!(body(&requests[1])["text"], texts::CANNOT_REMOVE);
    }

    #[tokio::test]
    async fn a_press_of_an_unknown_button_removes_nothing() {
        let telegram = serve(vec![DONE]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle_callback(press("something-else")).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(method(&requests[0]), "answerCallbackQuery");
    }
}
