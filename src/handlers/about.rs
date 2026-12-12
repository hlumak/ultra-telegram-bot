//! `/about` (and `/start` in a private chat): what the bot can do.

use anyhow::Result;
use frankenstein::types::Message;

use crate::app::App;
use crate::telegram::{Target, send_html};
use crate::texts;

pub async fn send(app: &App, message: &Message) -> Result<()> {
    if app.talk.is_some() {
        send_html(&app.bot, Target::of(message), &texts::about_with_talk()).await?;
    } else {
        send_html(&app.bot, Target::of(message), texts::ABOUT).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::testing::{ANSWER, SENT, app, app_that_talks, body, group_message, serve};
    use crate::texts;

    #[tokio::test]
    async fn the_bot_tells_about_trokhym_only_when_he_is_there() {
        let telegram = serve(vec![SENT, SENT]).await;
        let rates = serve(vec![]).await;
        let llm = serve(vec![ANSWER]).await;

        let (with_him, _dir) = app_that_talks(&telegram, &rates, &llm).await;
        with_him.handle(group_message("/about")).await;
        let (without_him, _dir) = app(&telegram, &rates).await;
        without_him.handle(group_message("/about")).await;

        let requests = telegram.requests();
        let with_him = body(&requests[0])["text"].as_str().unwrap().to_owned();
        assert!(with_him.contains("Трохим"), "{with_him}");
        assert!(with_him.ends_with("GitHub</a>"), "{with_him}");
        assert_eq!(body(&requests[1])["text"], texts::ABOUT);
    }
}
