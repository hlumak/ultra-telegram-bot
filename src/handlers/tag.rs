//! `/tag_all`, `/tag_all_without_msg` and `/set_tag_msg`.

use anyhow::{Context, Result};
use frankenstein::types::Message;
use tracing::{error, info, warn};

use crate::app::App;
use crate::handlers::about;
use crate::mentions;
use crate::tag_message::TagMessage;
use crate::telegram::{
    Target, is_forbidden, is_group, reply_text, reply_with_link_button, send_html, send_text,
    start_link,
};
use crate::texts;

/// What the "start the bot" button passes to `/start`. It only labels the link:
/// which group is being set up is remembered on the bot's side, never taken from it.
const START_PARAMETER: &str = "set_tag_msg";

/// Mentions every member of the group, after the group's tag message if asked to.
pub async fn tag_all(app: &App, message: &Message, with_message: bool) -> Result<()> {
    let target = Target::of(message);
    if !is_group(message) {
        return Ok(send_text(&app.bot, target, texts::GROUP_ONLY).await?);
    }
    let Some(members) = &app.members else {
        return Ok(send_text(&app.bot, target, texts::TAGGING_NOT_CONFIGURED).await?);
    };

    // The member list is fetched while the tag message is on its way.
    let (sent, members) = tokio::join!(
        async {
            if with_message {
                send_tag_message(app, target).await
            } else {
                Ok(())
            }
        },
        members.list(target.chat_id),
    );
    // A broken tag message (say, a file Telegram no longer has) must not stop the tagging.
    if let Err(error) = sent {
        warn!(
            chat = target.chat_id,
            "sending the tag message failed: {error:#}"
        );
    }

    let members = match members {
        Ok(members) if !members.is_empty() => members,
        Ok(_) => return Ok(send_text(&app.bot, target, texts::NO_MEMBERS).await?),
        Err(error) => {
            error!(chat = target.chat_id, "listing members failed: {error:#}");
            return Ok(send_text(&app.bot, target, texts::NO_MEMBERS).await?);
        }
    };

    for chunk in mentions::chunks(&members) {
        send_html(&app.bot, target, &chunk).await?;
    }
    info!(
        chat = target.chat_id,
        members = members.len(),
        "tagged everyone"
    );
    Ok(())
}

async fn send_tag_message(app: &App, target: Target) -> Result<()> {
    match app.store.tag_message(target.chat_id).await? {
        Some(tag_message) => tag_message.send(&app.bot, target).await?,
        None => send_text(&app.bot, target, texts::DEFAULT_TAG_TEXT).await?,
    }
    Ok(())
}

/// `/set_tag_msg` in a group: takes the new tag message from the message being
/// replied to, or asks the user to send it to the bot privately.
pub async fn start_setup(app: &App, message: &Message) -> Result<()> {
    let target = Target::of(message);
    if !is_group(message) {
        return Ok(send_text(&app.bot, target, texts::GROUP_ONLY).await?);
    }

    // In a forum topic every message "replies" to the topic's first service
    // message; that one is not something the user picked.
    let replied_to = message
        .reply_to_message
        .as_deref()
        .filter(|reply| reply.forum_topic_created.is_none());
    if let Some(source) = replied_to {
        return save(app, source, target.chat_id, target).await;
    }

    // Whoever writes as the group cannot be written to: Telegram hides who it is.
    if message.sender_chat.is_some() {
        return Ok(reply_text(&app.bot, message, texts::TAG_SETUP_ANONYMOUS).await?);
    }

    let user_id = message
        .from
        .as_ref()
        .context("the command has no sender")?
        .id;
    let private_chat = Target::chat(i64::try_from(user_id)?);

    app.pending_tag_setups().insert(user_id, target.chat_id);
    let Err(error) = send_text(&app.bot, private_chat, texts::SEND_TAG_MESSAGE).await else {
        return Ok(());
    };

    // The user has never started the bot, so it may not write to them yet. The
    // request stays pending: the button opens the private chat, and `/start`
    // there picks the request up (see `greet`).
    if is_forbidden(&error) {
        let link = start_link(&app.bot_username, START_PARAMETER);
        reply_with_link_button(
            &app.bot,
            message,
            texts::START_BOT_FIRST,
            texts::START_BOT_BUTTON,
            link,
        )
        .await?;
        return Ok(());
    }

    // The request cannot be completed, so do not leave it pending.
    app.pending_tag_setups().remove(&user_id);
    send_text(&app.bot, target, texts::TRY_LATER).await?;
    Err(error).context("cannot message the user privately")
}

/// `/start` in a private chat: continues a `/set_tag_msg` request that was waiting
/// for the user to start the bot, or else introduces the bot.
pub async fn greet(app: &App, message: &Message) -> Result<()> {
    let has_pending_setup = message
        .from
        .as_ref()
        .is_some_and(|user| app.pending_tag_setups().contains_key(&user.id));

    if has_pending_setup {
        send_text(&app.bot, Target::of(message), texts::SEND_TAG_MESSAGE).await?;
        return Ok(());
    }
    about::send(app, message).await
}

/// A private message that is not a command: the content promised by `/set_tag_msg`.
pub async fn finish_setup(app: &App, message: &Message) -> Result<()> {
    let target = Target::of(message);
    let group = message
        .from
        .as_ref()
        .and_then(|user| app.pending_tag_setups().remove(&user.id));

    match group {
        Some(group_chat_id) => save(app, message, group_chat_id, target).await,
        None => Ok(send_text(&app.bot, target, texts::NO_PENDING_REQUEST).await?),
    }
}

/// Stores `source` as the tag message of the group and reports the outcome to `reply_to`.
async fn save(app: &App, source: &Message, group_chat_id: i64, reply_to: Target) -> Result<()> {
    let Some(tag_message) = TagMessage::from_message(source) else {
        return Ok(send_text(&app.bot, reply_to, texts::UNSUPPORTED_TAG_MESSAGE).await?);
    };

    if let Err(error) = app.store.set_tag_message(group_chat_id, &tag_message).await {
        send_text(&app.bot, reply_to, texts::TAG_MESSAGE_UPDATE_FAILED).await?;
        return Err(error).context("cannot store the tag message");
    }

    info!(chat = group_chat_id, "tag message updated");
    Ok(send_text(&app.bot, reply_to, texts::TAG_MESSAGE_UPDATED).await?)
}

#[cfg(test)]
mod tests {
    use frankenstein::types::Message;

    use crate::testing::{SENT, app, body, serve};
    use crate::texts;

    #[tokio::test]
    async fn an_admin_who_writes_as_the_group_is_told_how_to_set_the_message() {
        let telegram = serve(vec![SENT]).await;
        let rates = serve(vec![]).await;
        let (app, _dir) = app(&telegram, &rates).await;
        let message: Message = serde_json::from_str(
            r#"{"message_id":7,"date":1700000000,
                "chat":{"id":-100,"type":"supergroup","title":"Group"},
                "sender_chat":{"id":-100,"type":"supergroup","title":"Group"},
                "from":{"id":1087968824,"is_bot":true,"first_name":"Group",
                    "username":"GroupAnonymousBot"},
                "text":"/set_tag_msg"}"#,
        )
        .unwrap();

        app.handle(message).await;

        let requests = telegram.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(body(&requests[0])["chat_id"], -100);
        assert_eq!(body(&requests[0])["text"], texts::TAG_SETUP_ANONYMOUS);
        assert!(app.pending_tag_setups().is_empty());
    }
}
