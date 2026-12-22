//! The two questions the server has for the bot.

use std::net::SocketAddr;
use std::time::Duration;

use reqwest::Client;
use serde::Serialize;
use serde::de::DeserializeOwned;
use uno_link::{ENTER, EnterAnswer, EnterRequest, SECRET_HEADER, TABLE, TableAnswer, TableReport};

/// The bot may have to ask Telegram before it answers.
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Bot {
    http: Client,
    address: SocketAddr,
    secret: String,
}

impl Bot {
    pub fn new(address: SocketAddr, secret: String) -> Self {
        Self {
            http: Client::new(),
            address,
            secret,
        }
    }

    /// Who opened the page, and may they come in?
    pub async fn enter(&self, request: &EnterRequest) -> reqwest::Result<EnterAnswer> {
        self.ask(ENTER, request).await
    }

    /// Tells how a table stands and hears whether it is still wanted.
    pub async fn table(&self, report: &TableReport) -> reqwest::Result<TableAnswer> {
        self.ask(TABLE, report).await
    }

    async fn ask<Answer: DeserializeOwned>(
        &self,
        path: &str,
        question: &impl Serialize,
    ) -> reqwest::Result<Answer> {
        self.http
            .post(format!("http://{}{path}", self.address))
            .header(SECRET_HEADER, &self.secret)
            .timeout(PATIENCE)
            .json(question)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }
}
