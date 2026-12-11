//! Exchange rates, fetched when an amount needs converting and kept for a while.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tokio::sync::Mutex;
use tracing::warn;

use crate::money::{Amount, Currency};

/// Coinbase's public rates: ordinary money and coins in one answer, no key needed.
pub const COINBASE: &str = "https://api.coinbase.com/v2/exchange-rates?currency=USD";

/// How long fetched rates are used before asking for new ones.
const FRESH_FOR: Duration = Duration::from_hours(1);
/// How old rates may be when the service does not answer. Older ones would
/// mislead more than silence does.
const USABLE_FOR: Duration = Duration::from_hours(12);
/// The answer goes to a chat that is waiting for it.
const TIMEOUT: Duration = Duration::from_secs(10);

/// What one US dollar buys of every currency the bot knows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Table {
    per_dollar: [f64; Currency::COUNT],
}

impl Table {
    /// How much of the currency `to` the `amount` is worth.
    pub fn convert(&self, amount: Amount, to: Currency) -> f64 {
        amount.value / self.per_dollar[amount.currency as usize] * self.per_dollar[to as usize]
    }

    /// Reads the rates out of the service's answer.
    pub fn from_reply(body: &str) -> Result<Self> {
        let rates = serde_json::from_str::<Reply>(body)
            .context("the rates are not in the expected shape")?
            .data
            .rates;

        let mut per_dollar = [0.0; Currency::COUNT];
        for (currency, rate) in [
            (Currency::Uah, rates.uah),
            (Currency::Usd, rates.usd),
            (Currency::Eur, rates.eur),
            (Currency::Gbp, rates.gbp),
            (Currency::Pln, rates.pln),
            (Currency::Btc, rates.btc),
            (Currency::Eth, rates.eth),
            (Currency::Ton, rates.ton),
        ] {
            let rate: f64 = rate
                .parse()
                .with_context(|| format!("the {currency:?} rate {rate:?} is not a number"))?;
            ensure!(
                rate.is_finite() && rate > 0.0,
                "the {currency:?} rate is {rate}"
            );
            per_dollar[currency as usize] = rate;
        }
        Ok(Self { per_dollar })
    }
}

/// The part of the service's answer the bot reads: hundreds of other
/// currencies come along and are skipped.
#[derive(Deserialize)]
struct Reply {
    data: ReplyData,
}

#[derive(Deserialize)]
struct ReplyData {
    rates: ReplyRates,
}

#[derive(Deserialize)]
#[serde(rename_all = "UPPERCASE")]
struct ReplyRates {
    uah: String,
    usd: String,
    eur: String,
    gbp: String,
    pln: String,
    btc: String,
    eth: String,
    ton: String,
}

pub struct Rates {
    http: reqwest::Client,
    url: String,
    /// The last rates fetched, and when. Held while fetching, so that several
    /// messages at once cost one request.
    last: Mutex<Option<(Instant, Table)>>,
}

impl Rates {
    /// Rates read from the service at `url`, through the client `http`.
    /// Nothing is fetched until the first amount shows up.
    pub fn new(http: reqwest::Client, url: String) -> Self {
        Self {
            http,
            url,
            last: Mutex::default(),
        }
    }

    /// The current rates: the ones in hand if they are fresh, new ones otherwise.
    pub async fn table(&self) -> Result<Table> {
        self.table_at(Instant::now()).await
    }

    /// The rates as they are at the moment `now`.
    async fn table_at(&self, now: Instant) -> Result<Table> {
        let mut last = self.last.lock().await;
        let age = |fetched: Instant| now.saturating_duration_since(fetched);

        if let Some((fetched, table)) = *last
            && age(fetched) < FRESH_FOR
        {
            return Ok(table);
        }

        match self.fetch().await {
            Ok(table) => {
                *last = Some((now, table));
                Ok(table)
            }
            Err(error) => match *last {
                Some((fetched, table)) if age(fetched) < USABLE_FOR => {
                    warn!("using the rates in hand, new ones did not come: {error:#}");
                    Ok(table)
                }
                _ => Err(error),
            },
        }
    }

    async fn fetch(&self) -> Result<Table> {
        let response = self
            .http
            .get(&self.url)
            .timeout(TIMEOUT)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .context("the rates service did not answer")?;
        let body = response
            .text()
            .await
            .context("the rates did not arrive whole")?;
        Table::from_reply(&body)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::Rates;
    use crate::money::{Amount, Currency};
    use crate::testing::{DOWN, RATES, Server, serve};

    /// The rates a while later: one dollar is 50 hryvnias, not 40.
    const LATER_REPLY: &str = r#"{"data":{"currency":"USD","rates":{"BTC":"0.00002","ETH":"0.0005",
        "EUR":"0.8","GBP":"0.5","PLN":"4","TON":"1.25","UAH":"50","USD":"1.0"}}}"#;

    const MINUTE: Duration = Duration::from_mins(1);
    const HOUR: Duration = Duration::from_hours(1);

    fn rates(server: &Server) -> Rates {
        Rates::new(reqwest::Client::new(), format!("{}/rates", server.url))
    }

    fn amount(value: f64, currency: Currency) -> Amount {
        Amount { value, currency }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= expected.abs() * 1e-9,
            "{actual} is not {expected}"
        );
    }

    /// What a hundred dollars is in hryvnias by the rates in force at `now`.
    async fn hryvnias_for_100_dollars(rates: &Rates, now: Instant) -> f64 {
        let table = rates.table_at(now).await.unwrap();
        table.convert(amount(100.0, Currency::Usd), Currency::Uah)
    }

    #[tokio::test]
    async fn an_amount_is_converted_by_the_rates_of_the_service() {
        let server = serve(vec![(200, RATES)]).await;
        let table = rates(&server).table_at(Instant::now()).await.unwrap();

        for (value, from, to, expected) in [
            (50.0, Currency::Usd, Currency::Uah, 2000.0),
            (50.0, Currency::Usd, Currency::Usd, 50.0),
            (100.0, Currency::Uah, Currency::Eur, 2.0),
            (10.0, Currency::Gbp, Currency::Pln, 80.0),
            (0.1, Currency::Btc, Currency::Usd, 5000.0),
            (2.0, Currency::Eth, Currency::Uah, 160_000.0),
            (5.0, Currency::Ton, Currency::Eur, 3.2),
        ] {
            assert_close(table.convert(amount(value, from), to), expected);
        }
        assert!(server.requests()[0].starts_with("GET /rates HTTP/1.1\r\n"));
    }

    #[tokio::test]
    async fn rates_are_fetched_once_while_they_are_fresh() {
        let server = serve(vec![(200, RATES), (200, LATER_REPLY)]).await;
        let rates = rates(&server);
        let start = Instant::now();

        assert_close(hryvnias_for_100_dollars(&rates, start).await, 4000.0);
        let almost_an_hour_later = start + 59 * MINUTE;
        assert_close(
            hryvnias_for_100_dollars(&rates, almost_an_hour_later).await,
            4000.0,
        );
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn rates_are_fetched_again_after_an_hour() {
        let server = serve(vec![(200, RATES), (200, LATER_REPLY)]).await;
        let rates = rates(&server);
        let start = Instant::now();

        assert_close(hryvnias_for_100_dollars(&rates, start).await, 4000.0);
        assert_close(
            hryvnias_for_100_dollars(&rates, start + 61 * MINUTE).await,
            5000.0,
        );
    }

    #[tokio::test]
    async fn the_last_rates_serve_while_the_service_is_down() {
        let server = serve(vec![(200, RATES), DOWN]).await;
        let rates = rates(&server);
        let start = Instant::now();

        assert_close(hryvnias_for_100_dollars(&rates, start).await, 4000.0);
        assert_close(
            hryvnias_for_100_dollars(&rates, start + 11 * HOUR).await,
            4000.0,
        );
        assert_eq!(server.requests().len(), 2, "a refresh was tried");
    }

    #[tokio::test]
    async fn rates_half_a_day_old_are_too_old_to_use() {
        let server = serve(vec![(200, RATES), DOWN]).await;
        let rates = rates(&server);
        let start = Instant::now();

        rates.table_at(start).await.unwrap();
        assert!(rates.table_at(start + 13 * HOUR).await.is_err());
    }

    #[tokio::test]
    async fn without_any_rates_a_failure_is_an_error() {
        let server = serve(vec![DOWN]).await;
        assert!(rates(&server).table_at(Instant::now()).await.is_err());
    }

    #[tokio::test]
    async fn a_reply_without_a_known_currency_is_an_error() {
        const NO_HRYVNIA: &str = r#"{"data":{"currency":"USD","rates":{"BTC":"0.00002",
            "ETH":"0.0005","EUR":"0.8","GBP":"0.5","PLN":"4","TON":"1.25","USD":"1.0"}}}"#;
        let server = serve(vec![(200, NO_HRYVNIA)]).await;
        assert!(rates(&server).table_at(Instant::now()).await.is_err());
    }

    #[tokio::test]
    async fn a_rate_of_zero_is_an_error() {
        const FREE_EUROS: &str = r#"{"data":{"currency":"USD","rates":{"BTC":"0.00002",
            "ETH":"0.0005","EUR":"0","GBP":"0.5","PLN":"4","TON":"1.25","UAH":"40","USD":"1.0"}}}"#;
        let server = serve(vec![(200, FREE_EUROS)]).await;
        assert!(rates(&server).table_at(Instant::now()).await.is_err());
    }
}
