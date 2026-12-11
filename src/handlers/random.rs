//! The games of chance: answers "!інфа …", "!хто …", "!сватаємо" and
//! "!відповідь …", and lets a member step out of the games with `/leave_join_random`.

use anyhow::Result;
use frankenstein::types::Message;
use tracing::{error, info};

use crate::app::App;
use crate::games::{self, Game};
use crate::mentions::Member;
use crate::telegram::{is_group, reply_html, reply_text};
use crate::texts;

/// Plays the `game` that `message` asks for and answers it.
pub async fn play(app: &App, message: &Message, game: Game<'_>) -> Result<()> {
    match game {
        Game::Chance(statement) => {
            let text = games::chance(statement, fastrand::u8(0..=100));
            reply_text(&app.bot, message, &text).await?;
        }
        Game::Answer => {
            reply_text(&app.bot, message, games::answer(fastrand::bool())).await?;
        }
        Game::Who(question) => {
            let Some(players) = players(app, message, 1).await? else {
                return Ok(());
            };
            let chosen = &players[fastrand::usize(..players.len())];
            reply_html(&app.bot, message, &games::who(question, chosen)).await?;
        }
        Game::Pair => {
            let Some(players) = players(app, message, 2).await? else {
                return Ok(());
            };
            let first = fastrand::usize(..players.len());
            let second = fastrand::usize(..players.len() - 1);
            if let Some((first, second)) = games::two(&players, first, second) {
                reply_html(&app.bot, message, &games::pair(first, second)).await?;
            }
        }
    }
    Ok(())
}

/// `/leave_join_random`: takes the sender out of the group's games, or back in.
pub async fn toggle(app: &App, message: &Message) -> Result<()> {
    if !is_group(message) {
        return Ok(reply_text(&app.bot, message, texts::GROUP_ONLY).await?);
    }
    let Some(user) = message.from.as_deref() else {
        return Ok(());
    };

    let user_id = i64::try_from(user.id)?;
    let plays = app.store.toggle_playing(message.chat.id, user_id).await?;
    info!(
        chat = message.chat.id,
        user = user_id,
        plays,
        "games toggled"
    );

    let text = if plays {
        texts::JOINED_GAMES
    } else {
        texts::LEFT_GAMES
    };
    Ok(reply_text(&app.bot, message, text).await?)
}

/// The members of the group to choose from, at least `needed` of them. When
/// there is no one to give, says why in the chat and returns `None`.
async fn players(app: &App, message: &Message, needed: usize) -> Result<Option<Vec<Member>>> {
    if !is_group(message) {
        reply_text(&app.bot, message, texts::GROUP_ONLY).await?;
        return Ok(None);
    }
    let Some(members) = &app.members else {
        reply_text(&app.bot, message, texts::GAMES_NOT_CONFIGURED).await?;
        return Ok(None);
    };

    let chat_id = message.chat.id;
    let members = match members.list(chat_id).await {
        Ok(members) => members,
        Err(error) => {
            error!(chat = chat_id, "listing members failed: {error:#}");
            reply_text(&app.bot, message, texts::NO_MEMBERS).await?;
            return Ok(None);
        }
    };

    let players = games::players(members, &app.store.opted_out(chat_id).await?);
    if players.len() < needed {
        reply_text(&app.bot, message, texts::NOT_ENOUGH_PLAYERS).await?;
        return Ok(None);
    }
    Ok(Some(players))
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;

    use frankenstein::types::Message;
    use serde_json::Value;

    use crate::testing::{SENT, app, body, group_message, private_message, serve};
    use crate::texts;

    /// What the bot said in answer to `message`, and to which message it replied.
    fn said(message: Message) -> Pin<Box<dyn Future<Output = (String, Value)>>> {
        Box::pin(async move {
            let telegram = serve(vec![SENT]).await;
            let rates = serve(vec![]).await;
            let (app, _dir) = app(&telegram, &rates).await;

            app.handle(message).await;

            let requests = telegram.requests();
            assert_eq!(requests.len(), 1);
            let sent = body(&requests[0]);
            (
                sent["text"].as_str().unwrap().to_owned(),
                sent["reply_parameters"]["message_id"].clone(),
            )
        })
    }

    #[tokio::test]
    async fn a_statement_gets_its_chance_in_percent() {
        let (text, replied_to) = said(group_message("!інфа завтра буде сніг")).await;

        let percent = text
            .strip_prefix("🔮 Завтра буде сніг — вірогідність ")
            .and_then(|rest| rest.strip_suffix('%'))
            .unwrap_or_else(|| panic!("unexpected answer: {text}"));
        assert!(percent.parse::<u8>().unwrap() <= 100, "{text}");
        assert_eq!(replied_to, 7);
    }

    #[tokio::test]
    async fn a_question_gets_a_yes_or_a_no() {
        let (text, replied_to) = said(group_message("!відповідь йти на пари?")).await;
        assert!(["🎱 Так", "🎱 Ні"].contains(&text.as_str()), "{text}");
        assert_eq!(replied_to, 7);
    }

    #[tokio::test]
    async fn the_games_without_members_work_in_a_private_chat() {
        let (text, _) = said(private_message("!інфа я здам сесію")).await;
        assert!(
            text.starts_with("🔮 Я здам сесію — вірогідність "),
            "{text}"
        );
    }

    #[tokio::test]
    async fn choosing_a_member_needs_a_group() {
        assert_eq!(
            said(private_message("!хто молодець")).await.0,
            texts::GROUP_ONLY
        );
        assert_eq!(
            said(private_message("!сватаємо")).await.0,
            texts::GROUP_ONLY
        );
    }

    #[tokio::test]
    async fn choosing_a_member_needs_the_member_list() {
        let (text, _) = said(group_message("!хто молодець")).await;
        assert_eq!(text, texts::GAMES_NOT_CONFIGURED);
        let (text, _) = said(group_message("!шиперимо")).await;
        assert_eq!(text, texts::GAMES_NOT_CONFIGURED);
    }

    #[tokio::test]
    async fn a_member_steps_out_of_the_games_and_back_in() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;

        app.handle(group_message("/leave_join_random")).await;
        assert_eq!(app.store.opted_out(-100).await.unwrap(), [5]);
        app.handle(group_message("/leave_join_random")).await;
        assert_eq!(app.store.opted_out(-100).await.unwrap(), [] as [i64; 0]);

        let requests = telegram.requests();
        assert_eq!(body(&requests[0])["text"], texts::LEFT_GAMES);
        assert_eq!(body(&requests[1])["text"], texts::JOINED_GAMES);
    }

    #[tokio::test]
    async fn stepping_out_of_the_games_needs_a_group() {
        let (text, _) = said(private_message("/leave_join_random")).await;
        assert_eq!(text, texts::GROUP_ONLY);
    }
}
