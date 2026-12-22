//! Where the UNO web server asks the bot its questions. The bot listens on
//! the loopback only and answers nobody who does not know the secret.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};
use uno_link::{
    ENTER, EnterAnswer, EnterRequest, SECRET_HEADER, TABLE, TableAnswer, TableReport, same_secret,
};

use crate::app::App;
use crate::handlers::uno::{self, Uno};

/// What Telegram tells about a person takes a kilobyte or two.
const LONGEST_QUESTION: usize = 64 * 1024;
const STOP_WITHIN: Duration = Duration::from_secs(10);

/// The bot's side of the link while it is up.
pub struct Link {
    app: Arc<App>,
    stop: CancellationToken,
    serving: JoinHandle<()>,
}

/// Answers whoever connects to `listener`.
pub fn listen(app: Arc<App>, listener: TcpListener) -> Link {
    let stop = CancellationToken::new();
    let router = Router::new()
        .route(ENTER, post(enter))
        .route(TABLE, post(table))
        .layer(DefaultBodyLimit::max(LONGEST_QUESTION))
        // Outermost, and for unknown paths too: a stranger learns nothing.
        .layer(middleware::from_fn_with_state(Arc::clone(&app), let_in))
        .with_state(Arc::clone(&app));
    let stopped = stop.clone().cancelled_owned();
    let serving = tokio::spawn(async move {
        let serving = axum::serve(listener, router).with_graceful_shutdown(stopped);
        if let Err(error) = serving.await {
            error!("the UNO web server cannot reach the bot any more: {error}");
        }
    });
    Link { app, stop, serving }
}

/// Lets through only whoever knows the secret.
async fn let_in(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let given = request.headers().get(SECRET_HEADER);
    let known = (app.uno.as_ref())
        .zip(given)
        .is_some_and(|(uno, given)| same_secret(given.as_bytes(), uno.secret.as_bytes()));
    if known {
        next.run(request).await
    } else {
        warn!("somebody without the secret knocked where the UNO web server does");
        StatusCode::UNAUTHORIZED.into_response()
    }
}

async fn enter(
    State(app): State<Arc<App>>,
    Json(request): Json<EnterRequest>,
) -> Result<Json<EnterAnswer>, StatusCode> {
    answer(uno::enter(&app, playing(&app)?, &request).await)
}

async fn table(
    State(app): State<Arc<App>>,
    Json(report): Json<TableReport>,
) -> Result<Json<TableAnswer>, StatusCode> {
    answer(uno::table(&app, playing(&app)?, report).await)
}

fn playing(app: &App) -> Result<&Uno, StatusCode> {
    app.uno.as_ref().ok_or(StatusCode::NOT_FOUND)
}

/// The web server asks again after a failure, so it only has to know there was one.
fn answer<T>(outcome: anyhow::Result<T>) -> Result<Json<T>, StatusCode> {
    outcome.map(Json).map_err(|error| {
        error!("a question of the UNO web server stays unanswered: {error:#}");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}

impl Link {
    /// Answers what was asked already, shows the groups the last changes and lets go of the app.
    pub async fn stop(self) {
        let Self {
            app,
            stop,
            mut serving,
        } = self;
        stop.cancel();
        if timeout(STOP_WITHIN, &mut serving).await.is_err() {
            serving.abort();
            let _ = serving.await;
        }
        if let Some(uno) = &app.uno
            && timeout(STOP_WITHIN, uno.finish()).await.is_err()
        {
            warn!("some changes of the tables of UNO stay unshown");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::Arc;

    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use uno_link::{ENTER, SECRET_HEADER, TABLE};

    use crate::store::UnoTable;
    use crate::testing::{NOTHING, SENT, UNO_SECRET, app_with_uno, body, serve};

    use super::{Link, listen};

    const CODE: &str = "AAAAAAAAAAAAAAAAAAAAAA";

    async fn link(app: Arc<crate::app::App>) -> (Link, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        (listen(app, listener), address)
    }

    async fn ask(
        address: SocketAddr,
        path: &str,
        secret: Option<&str>,
        question: &Value,
    ) -> (u16, String) {
        let mut request = reqwest::Client::new()
            .post(format!("http://{address}{path}"))
            .json(question);
        if let Some(secret) = secret {
            request = request.header(SECRET_HEADER, secret);
        }
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    }

    #[tokio::test]
    async fn whoever_does_not_know_the_secret_is_not_answered() {
        let telegram = serve(vec![]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let (_link, address) = link(app).await;

        let wrong = "x".repeat(UNO_SECRET.len());
        for secret in [None, Some(""), Some("short"), Some(wrong.as_str())] {
            for path in [ENTER, TABLE, "/"] {
                let (status, _) = ask(address, path, secret, &json!({"nonsense": 1})).await;
                assert_eq!(status, 401, "{path} {secret:?}");
            }
        }
        assert_eq!(telegram.requests(), NOTHING);
    }

    #[tokio::test]
    async fn the_web_server_is_answered() {
        let telegram = serve(vec![]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let (_link, address) = link(app).await;

        let question = json!({"code": CODE, "init_data": "hash=0"});
        let (status, answer) = ask(address, ENTER, Some(UNO_SECRET), &question).await;
        assert_eq!(status, 200);
        assert_eq!(answer, r#"{"answer":"refused","reason":"expired"}"#);

        let question = json!({"code": CODE, "round": 1, "stage": {"is": "closed"}});
        let (status, answer) = ask(address, TABLE, Some(UNO_SECRET), &question).await;
        assert_eq!((status, answer.as_str()), (200, r#""gone""#));
    }

    #[tokio::test]
    async fn stopping_shows_the_last_change_and_lets_go_of_the_app() {
        let telegram = serve(vec![SENT; 3]).await;
        let web = serve(vec![]).await;
        let (app, _dir) = app_with_uno(&telegram, &web).await;
        let table = UnoTable {
            chat_id: -100,
            code: CODE.to_owned(),
            thread_id: None,
            message_id: Some(8),
            host_id: None,
            round: 1,
            stage: None,
            heard_at: 0,
        };
        app.store.set_uno_table(&table).await.unwrap();
        let (link, address) = link(Arc::clone(&app)).await;
        for player in ["one", "two", "three"] {
            let stage = json!({"is": "waiting", "players": [player]});
            let question = json!({"code": CODE, "round": 1, "stage": stage});
            let (status, _) = ask(address, TABLE, Some(UNO_SECRET), &question).await;
            assert_eq!(status, 200);
        }

        link.stop().await;

        let requests = telegram.requests();
        let last = body(requests.last().unwrap())["text"].to_string();
        assert!(last.contains("three"), "{last}");
        assert!(Arc::into_inner(app).is_some());
    }
}
