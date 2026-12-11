//! The message a group has chosen to open `/tag_all` with.

use frankenstein::client_reqwest::Bot;
use frankenstein::methods::{
    SendAnimationParams, SendAudioParams, SendDocumentParams, SendMessageParams, SendPhotoParams,
    SendStickerParams, SendVideoNoteParams, SendVideoParams, SendVoiceParams,
};
use frankenstein::types::{Message, MessageEntity};
use frankenstein::{AsyncTelegramApi, Error};
use serde::{Deserialize, Serialize};

use crate::telegram::Target;

/// Stored as JSON. Text keeps its entities, so formatting and custom emoji survive;
/// media is kept as a Telegram `file_id`, which only the bot that received it can reuse.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TagMessage {
    Text {
        text: String,
        #[serde(default)]
        entities: Vec<MessageEntity>,
    },
    Media {
        kind: MediaKind,
        file_id: String,
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        caption_entities: Vec<MessageEntity>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Animation,
    Sticker,
    Video,
    Photo,
    Audio,
    Voice,
    VideoNote,
    Document,
}

impl TagMessage {
    /// Reads a tag message out of what a user sent, or `None` for unsupported content
    /// (polls, locations, service messages, …).
    pub fn from_message(message: &Message) -> Option<Self> {
        if let Some(text) = &message.text {
            return Some(Self::Text {
                text: text.clone(),
                entities: message.entities.clone().unwrap_or_default(),
            });
        }

        // An animation also carries a `document`, so it has to be checked first.
        let (kind, file_id) = None
            .or_else(|| Some((MediaKind::Animation, &message.animation.as_ref()?.file_id)))
            .or_else(|| Some((MediaKind::Sticker, &message.sticker.as_ref()?.file_id)))
            .or_else(|| Some((MediaKind::Video, &message.video.as_ref()?.file_id)))
            // Sizes come smallest first; the last one is the original.
            .or_else(|| Some((MediaKind::Photo, &message.photo.as_ref()?.last()?.file_id)))
            .or_else(|| Some((MediaKind::Audio, &message.audio.as_ref()?.file_id)))
            .or_else(|| Some((MediaKind::Voice, &message.voice.as_ref()?.file_id)))
            .or_else(|| Some((MediaKind::VideoNote, &message.video_note.as_ref()?.file_id)))
            .or_else(|| Some((MediaKind::Document, &message.document.as_ref()?.file_id)))?;

        Some(Self::Media {
            kind,
            file_id: file_id.clone(),
            caption: message.caption.clone(),
            caption_entities: message.caption_entities.clone().unwrap_or_default(),
        })
    }

    pub async fn send(&self, bot: &Bot, target: Target) -> Result<(), Error> {
        match self {
            Self::Text { text, entities } => {
                let params = SendMessageParams::builder()
                    .chat_id(target.chat_id)
                    .maybe_message_thread_id(target.thread_id)
                    .text(text.as_str())
                    .maybe_entities(non_empty(entities))
                    .build();
                bot.send_message(&params).await.map(drop)
            }
            Self::Media {
                kind,
                file_id,
                caption,
                caption_entities,
            } => {
                send_media(
                    bot,
                    target,
                    *kind,
                    file_id,
                    caption.as_deref(),
                    caption_entities,
                )
                .await
            }
        }
    }
}

/// Builds and sends one `send*` request. Stickers and video notes take no caption.
macro_rules! send {
    ($bot:expr, $target:expr, $params:ident, $method:ident, $field:ident, $file_id:expr
        $(, $caption:expr, $entities:expr)?) => {{
        let params = $params::builder()
            .chat_id($target.chat_id)
            .maybe_message_thread_id($target.thread_id)
            .$field($file_id.to_owned())
            $(.maybe_caption($caption)
              .maybe_caption_entities(non_empty($entities)))?
            .build();
        $bot.$method(&params).await.map(drop)
    }};
}

async fn send_media(
    bot: &Bot,
    target: Target,
    kind: MediaKind,
    file_id: &str,
    caption: Option<&str>,
    entities: &[MessageEntity],
) -> Result<(), Error> {
    match kind {
        MediaKind::Animation => {
            send!(
                bot,
                target,
                SendAnimationParams,
                send_animation,
                animation,
                file_id,
                caption,
                entities
            )
        }
        MediaKind::Sticker => send!(
            bot,
            target,
            SendStickerParams,
            send_sticker,
            sticker,
            file_id
        ),
        MediaKind::Video => {
            send!(
                bot,
                target,
                SendVideoParams,
                send_video,
                video,
                file_id,
                caption,
                entities
            )
        }
        MediaKind::Photo => {
            send!(
                bot,
                target,
                SendPhotoParams,
                send_photo,
                photo,
                file_id,
                caption,
                entities
            )
        }
        MediaKind::Audio => {
            send!(
                bot,
                target,
                SendAudioParams,
                send_audio,
                audio,
                file_id,
                caption,
                entities
            )
        }
        MediaKind::Voice => {
            send!(
                bot,
                target,
                SendVoiceParams,
                send_voice,
                voice,
                file_id,
                caption,
                entities
            )
        }
        MediaKind::VideoNote => {
            send!(
                bot,
                target,
                SendVideoNoteParams,
                send_video_note,
                video_note,
                file_id
            )
        }
        MediaKind::Document => {
            send!(
                bot,
                target,
                SendDocumentParams,
                send_document,
                document,
                file_id,
                caption,
                entities
            )
        }
    }
}

fn non_empty(entities: &[MessageEntity]) -> Option<Vec<MessageEntity>> {
    (!entities.is_empty()).then(|| entities.to_vec())
}

#[cfg(test)]
mod tests {
    use frankenstein::types::Message;
    use serde_json::{Value, json};

    use super::{MediaKind, TagMessage};

    fn message(content: &Value) -> Message {
        let mut message = json!({
            "message_id": 1,
            "date": 0,
            "chat": { "id": -100, "type": "supergroup" },
        });
        message
            .as_object_mut()
            .unwrap()
            .extend(content.as_object().unwrap().clone());
        serde_json::from_value(message).unwrap()
    }

    fn file(file_id: &str) -> Value {
        json!({ "file_id": file_id, "file_unique_id": "u", "width": 1, "height": 1, "duration": 1,
                "length": 1, "type": "regular", "is_animated": false, "is_video": false })
    }

    fn media(kind: MediaKind, file_id: &str) -> TagMessage {
        TagMessage::Media {
            kind,
            file_id: file_id.to_owned(),
            caption: None,
            caption_entities: Vec::new(),
        }
    }

    #[test]
    fn text_keeps_its_entities() {
        let message = message(&json!({
            "text": "hi 😀",
            "entities": [{ "type": "custom_emoji", "offset": 3, "length": 2, "custom_emoji_id": "5" }],
        }));
        let Some(TagMessage::Text { text, entities }) = TagMessage::from_message(&message) else {
            panic!("expected text");
        };
        assert_eq!(text, "hi 😀");
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].custom_emoji_id.as_deref(), Some("5"));
    }

    #[test]
    fn each_media_kind_is_recognized() {
        let cases = [
            ("sticker", MediaKind::Sticker),
            ("video", MediaKind::Video),
            ("audio", MediaKind::Audio),
            ("voice", MediaKind::Voice),
            ("video_note", MediaKind::VideoNote),
            ("document", MediaKind::Document),
        ];
        for (field, kind) in cases {
            let message = message(&json!({ field: file("id") }));
            assert_eq!(
                TagMessage::from_message(&message),
                Some(media(kind, "id")),
                "{field}"
            );
        }
    }

    #[test]
    fn a_gif_is_an_animation_even_though_it_is_also_a_document() {
        let message = message(&json!({ "animation": file("gif"), "document": file("doc") }));
        assert_eq!(
            TagMessage::from_message(&message),
            Some(media(MediaKind::Animation, "gif"))
        );
    }

    #[test]
    fn the_largest_photo_size_and_the_caption_are_kept() {
        let message = message(&json!({
            "photo": [file("small"), file("large")],
            "caption": "look",
        }));
        assert_eq!(
            TagMessage::from_message(&message),
            Some(TagMessage::Media {
                kind: MediaKind::Photo,
                file_id: "large".to_owned(),
                caption: Some("look".to_owned()),
                caption_entities: Vec::new(),
            })
        );
    }

    #[test]
    fn unsupported_content_is_rejected() {
        let message = message(&json!({ "location": { "latitude": 1.0, "longitude": 2.0 } }));
        assert_eq!(TagMessage::from_message(&message), None);
    }

    #[test]
    fn it_survives_a_round_trip_through_json() {
        let original = media(MediaKind::VideoNote, "abc");
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(serde_json::from_str::<TagMessage>(&json).unwrap(), original);
    }
}
