//! Stands in for the bot while the game is worked on: it lets anybody in under
//! the name in their link, so that a few browser tabs can play each other.
//!
//! ```sh
//! export UNO_SECRET=0123456789abcdef0123456789abcdef
//! cargo run -p uno --example dev_bot &
//! cargo run -p uno --bin ultra-uno
//! ```
//!
//! Then open the links it prints, one per tab. The names can be given as
//! arguments. The real programs know nothing of this one: a page that opens
//! these links with the real bot behind it is turned away.

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use uno_link::{
    BOT_ADDRESS, ENTER, EnterAnswer, EnterRequest, Refusal, SECRET_HEADER, TABLE, TableAnswer,
    TableReport, WEB_ADDRESS, loopback,
};
use url::form_urlencoded;

fn setting(key: &str, otherwise: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| otherwise.to_owned())
}

fn encoded(fields: &[(&str, &str)]) -> String {
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let _ = dotenvy::dotenv();
    let web = setting("UNO_WEB_ADDR", WEB_ADDRESS);
    let code = setting("UNO_DEV_CODE", "DEVELOPMENTTABLE000000");
    let mut names: Vec<String> = std::env::args().skip(1).collect();
    if names.is_empty() {
        names = ["Оля", "Макс", "Іра", "Назар"].map(str::to_owned).to_vec();
    }
    for (id, name) in (1..).zip(&names) {
        // What Telegram adds to the address of a page it opens.
        let user = json!({"id": id, "first_name": name}).to_string();
        let init_data = encoded(&[("start_param", &code), ("user", &user), ("hash", "dev")]);
        let opened = encoded(&[
            ("tgWebAppData", &init_data),
            ("tgWebAppVersion", "8.0"),
            ("tgWebAppPlatform", "web"),
        ]);
        println!("{name}: http://{web}/#{opened}");
    }

    let address = loopback(&setting("UNO_BOT_ADDR", BOT_ADDRESS)).unwrap();
    let app = Router::new()
        .route(ENTER, post(enter))
        .route(TABLE, post(table));
    let listener = tokio::net::TcpListener::bind(address).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

fn check(headers: &HeaderMap) -> Result<(), StatusCode> {
    let given = headers.get(SECRET_HEADER).map(HeaderValue::as_bytes);
    if given == Some(setting("UNO_SECRET", "").as_bytes()) {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn enter(
    headers: HeaderMap,
    Json(request): Json<EnterRequest>,
) -> Result<Json<EnterAnswer>, StatusCode> {
    check(&headers)?;
    let user = form_urlencoded::parse(request.init_data.as_bytes())
        .find(|(name, _)| name == "user")
        .and_then(|(_, user)| serde_json::from_str::<Value>(&user).ok());
    let answer = user.and_then(|user| {
        Some(EnterAnswer::Welcome {
            user_id: user["id"].as_u64()?,
            name: user["first_name"].as_str()?.to_owned(),
            host_id: Some(1),
            round: 0,
        })
    });
    Ok(Json(answer.unwrap_or(EnterAnswer::Refused {
        reason: Refusal::Expired,
    })))
}

async fn table(
    headers: HeaderMap,
    Json(report): Json<TableReport>,
) -> Result<Json<TableAnswer>, StatusCode> {
    check(&headers)?;
    println!("round {}: {:?}", report.round, report.stage);
    Ok(Json(TableAnswer::Ok))
}
