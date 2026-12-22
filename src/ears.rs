//! What Трохим hears with: a voice message goes to a speech recognition
//! service and comes back as text, since the model that speaks for him takes
//! no sound. Any service that speaks `OpenAI`'s transcription API will do.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::multipart::{Form, Part};
use serde::Deserialize;

/// Groq's API, the part of it that is compatible with `OpenAI`'s.
pub const GROQ: &str = "https://api.groq.com/openai/v1";
/// The model that listens when none is named: the most accurate one there.
pub const DEFAULT_MODEL: &str = "whisper-large-v3";

/// The language spoken in the chats. Named, it is heard better and sooner.
const LANGUAGE: &str = "uk";
/// The chat is waiting for the answer, and the model still has to write it.
const TIMEOUT: Duration = Duration::from_secs(20);

/// How sure the model may be that nobody speaks, from 0 to 1, before its words
/// are not believed. This is where Whisper itself draws the line; over silence
/// it says 0.7 and more, over speech, even with noise in it, a quarter at most.
const SILENCE: f64 = 0.6;
/// What Whisper hears in noise, and as surely as if it were said: it has
/// learned from the subtitles of videos.
const HEARD_IN_NOISE: [&str; 2] = ["дякую за перегляд", "дякуємо за перегляд"];

pub struct Ears {
    http: reqwest::Client,
    api_url: String,
    api_key: String,
    model: String,
}

impl Ears {
    /// A client of the API at `api_url`, which has no trailing slash.
    pub fn new(http: reqwest::Client, api_url: String, api_key: String, model: String) -> Self {
        Self {
            http,
            api_url,
            api_key,
            model,
        }
    }

    /// The name of the model that listens.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// What is said in `sound`; empty when nothing is. The service tells the
    /// format by the ending of `file_name`.
    pub async fn words(&self, sound: Vec<u8>, file_name: &str) -> Result<String> {
        let form = Form::new()
            .part("file", Part::bytes(sound).file_name(file_name.to_owned()))
            .text("model", self.model.clone())
            .text("language", LANGUAGE)
            .text("temperature", "0")
            // Unlike the plain answer, this one tells speech from silence. It
            // takes no longer.
            .text("response_format", "verbose_json");

        // The address and the key stay out of the error: it goes to the log.
        let response = self
            .http
            .post(format!("{}/audio/transcriptions", self.api_url))
            .timeout(TIMEOUT)
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("the speech service did not answer")?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(reqwest::Error::without_url)
            .context("the speech service's answer broke off")?;

        if !status.is_success() {
            let kind = serde_json::from_str::<Refusal>(&text).map_or_else(
                |_| "an unreadable error".to_owned(),
                |refusal| refusal.error.kind,
            );
            bail!("the speech service answered {}: {kind}", status.as_u16());
        }

        // Why it cannot be read stays untold: that would quote what was said.
        let heard: Heard = serde_json::from_str(&text)
            .map_err(|_| anyhow!("the speech service's answer is not in the expected shape"))?;
        Ok(heard.words())
    }
}

/// The part of an answer the bot reads.
#[derive(Deserialize)]
struct Heard {
    text: String,
    /// The same text in pieces. Services other than Groq may leave it out.
    segments: Option<Vec<Segment>>,
}

impl Heard {
    /// What was said, without what the model made up.
    fn words(self) -> String {
        let segments = self.segments.unwrap_or_else(|| {
            vec![Segment {
                text: self.text,
                no_speech_prob: 0.0,
            }]
        });
        let words: String = (segments.into_iter())
            .filter(|segment| !segment.is_made_up())
            .map(|segment| segment.text)
            .collect();
        words.trim().to_owned()
    }
}

/// A sentence or so of what was heard.
#[derive(Deserialize)]
struct Segment {
    text: String,
    /// How likely it is that nobody speaks here, from 0 to 1.
    #[serde(default)]
    no_speech_prob: f64,
}

impl Segment {
    /// Whether nobody said these words. How sure the model is of them tells
    /// nothing: it is as sure of those it makes up.
    fn is_made_up(&self) -> bool {
        let words = self.text.to_lowercase();
        let words = words.trim_matches(|c: char| !c.is_alphabetic());
        self.no_speech_prob > SILENCE || HEARD_IN_NOISE.contains(&words)
    }
}

#[derive(Deserialize)]
struct Refusal {
    error: RefusalError,
}

#[derive(Deserialize)]
struct RefusalError {
    #[serde(rename = "type")]
    kind: String,
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_MODEL, Ears, GROQ};
    use crate::testing::{Server, serve};

    const KEY: &str = "gsk-secret-key";

    /// "Трохиме, ти тут?" in two pieces, both clearly speech.
    const HEARD: (u16, &str) = (
        200,
        r#"{"task":"transcribe","language":"Ukrainian","duration":3.1,
            "text":" Трохиме, ти тут? Шо робиш?",
            "segments":[
              {"id":0,"seek":0,"start":0,"end":1.5,"text":" Трохиме, ти тут?","tokens":[1],
               "temperature":0,"avg_logprob":-0.21,"compression_ratio":0.9,"no_speech_prob":0.01},
              {"id":1,"seek":0,"start":1.5,"end":3.1,"text":" Шо робиш?","tokens":[2],
               "temperature":0,"avg_logprob":-0.3,"compression_ratio":0.9,"no_speech_prob":0.01}],
            "x_groq":{"id":"req_1"}}"#,
    );

    fn ears_at(url: &str) -> Ears {
        Ears::new(
            reqwest::Client::new(),
            url.to_owned(),
            KEY.to_owned(),
            DEFAULT_MODEL.to_owned(),
        )
    }

    async fn words(reply: (u16, &'static str)) -> anyhow::Result<String> {
        let server = serve(vec![reply]).await;
        ears_at(&server.url)
            .words(b"OggS".to_vec(), "voice.ogg")
            .await
    }

    /// The one request `server` has received.
    fn request(server: &Server) -> String {
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        requests[0].clone()
    }

    /// The head and the content of the form field `name` of a request.
    fn field<'a>(request: &'a str, name: &str) -> (&'a str, &'a str) {
        let (_, part) = request
            .split_once(&format!("form-data; name=\"{name}\""))
            .unwrap_or_else(|| panic!("no field {name} in {request}"));
        let (head, rest) = part.split_once("\r\n\r\n").unwrap();
        (head, rest.split_once("\r\n--").unwrap().0)
    }

    #[tokio::test]
    async fn the_request_is_what_the_api_expects() {
        let server = serve(vec![HEARD]).await;

        ears_at(&server.url)
            .words(b"OggS-sound".to_vec(), "voice.ogg")
            .await
            .unwrap();

        let request = request(&server);
        let head = request.split_once("\r\n\r\n").unwrap().0.to_lowercase();
        assert!(head.starts_with("post /audio/transcriptions "), "{head}");
        assert!(
            head.contains("authorization: bearer gsk-secret-key"),
            "{head}"
        );
        assert!(
            head.contains("content-type: multipart/form-data; boundary="),
            "{head}"
        );

        let (file, sound) = field(&request, "file");
        assert!(file.contains("filename=\"voice.ogg\""), "{file}");
        assert_eq!(sound, "OggS-sound");
        assert_eq!(field(&request, "model").1, "whisper-large-v3");
        assert_eq!(field(&request, "language").1, "uk");
        assert_eq!(field(&request, "temperature").1, "0");
        // The plain answer does not tell speech from silence.
        assert_eq!(field(&request, "response_format").1, "verbose_json");
        // Over noise it would say the words of a prompt again and again.
        assert!(!request.contains("name=\"prompt\""), "{request}");
    }

    #[test]
    fn it_tells_which_model_listens() {
        assert_eq!(ears_at(GROQ).model(), "whisper-large-v3");
    }

    #[tokio::test]
    async fn the_words_are_all_the_pieces_together() {
        assert_eq!(words(HEARD).await.unwrap(), "Трохиме, ти тут? Шо робиш?");
    }

    #[tokio::test]
    async fn words_made_up_over_silence_are_dropped() {
        // What Groq answered to five seconds of silence, and to a tone.
        for silence in [
            r#"{"text":" Дякую за перегляд!","segments":[{"text":" Дякую за перегляд!",
                "avg_logprob":-0.23020522,"no_speech_prob":0.7006836}]}"#,
            r#"{"text":" Дякую!","segments":[{"text":" Дякую!",
                "avg_logprob":-0.32938704,"no_speech_prob":0.79785156}]}"#,
        ] {
            assert_eq!(words((200, silence)).await.unwrap(), "");
        }

        let ends_in_silence = r#"{"text":" Трохиме, привіт. Дякую!","segments":[
            {"text":" Трохиме, привіт.","avg_logprob":-0.2,"no_speech_prob":0.02},
            {"text":" Дякую!","avg_logprob":-0.3,"no_speech_prob":0.8}]}"#;
        assert_eq!(
            words((200, ends_in_silence)).await.unwrap(),
            "Трохиме, привіт."
        );
    }

    #[tokio::test]
    async fn thanks_for_watching_are_dropped_however_sure_it_is() {
        // What Groq answered to six seconds of noise.
        let noise = r#"{"text":" Дякую за перегляд!","segments":[{"text":" Дякую за перегляд!",
            "avg_logprob":-0.088288344,"no_speech_prob":0.15759277}]}"#;
        assert_eq!(words((200, noise)).await.unwrap(), "");
        let plain = r#"{"text":" Дякуємо за перегляд."}"#;
        assert_eq!(words((200, plain)).await.unwrap(), "");
    }

    #[tokio::test]
    async fn words_it_is_not_sure_of_are_kept() {
        let mumbled = r#"{"text":" Дякую! Та нє.","segments":[
            {"text":" Дякую!","avg_logprob":-0.2,"no_speech_prob":0.23},
            {"text":" Та нє.","avg_logprob":-0.9,"no_speech_prob":0.1}]}"#;
        assert_eq!(words((200, mumbled)).await.unwrap(), "Дякую! Та нє.");
    }

    #[tokio::test]
    async fn an_answer_without_pieces_is_taken_as_it_is() {
        // What a service that only knows the plain answer sends.
        let plain = r#"{"text":" Трохиме, ти тут? "}"#;
        assert_eq!(words((200, plain)).await.unwrap(), "Трохиме, ти тут?");
    }

    #[tokio::test]
    async fn silence_is_no_words_and_no_error() {
        assert_eq!(words((200, r#"{"text":""}"#)).await.unwrap(), "");
        let no_pieces = r#"{"text":" ","segments":[]}"#;
        assert_eq!(words((200, no_pieces)).await.unwrap(), "");
    }

    #[tokio::test]
    async fn an_error_names_its_kind_and_keeps_the_rest() {
        let refused = r#"{"error":{"message":"Invalid API Key gsk-secret-key",
            "type":"invalid_request_error","code":"invalid_api_key"}}"#;
        let text = format!("{:#}", words((401, refused)).await.unwrap_err());
        assert!(text.contains("401"), "{text}");
        assert!(text.contains("invalid_request_error"), "{text}");
        assert!(!text.contains(KEY), "{text}");

        let text = format!("{:#}", words((502, "<html>")).await.unwrap_err());
        assert!(text.contains("502"), "{text}");
    }

    #[tokio::test]
    async fn an_answer_in_another_shape_does_not_give_the_words_away() {
        // The JSON reader quotes what it did not expect.
        for answer in [r#""таємниця""#, r#"{"text":"а","segments":"таємниця"}"#] {
            let error = words((200, answer)).await.unwrap_err();
            let text = format!("{error:#} {error:?}");
            assert!(!text.contains("таємниця"), "{text}");
        }
    }

    #[tokio::test]
    async fn a_service_that_is_down_does_not_give_its_address_away() {
        // It has no replies left, so nobody listens there.
        let server = serve(vec![]).await;
        tokio::task::yield_now().await;
        let error = ears_at(&server.url)
            .words(b"OggS".to_vec(), "voice.ogg")
            .await
            .unwrap_err();

        let text = format!("{error:#} {error:?}");
        assert!(!text.contains("127.0.0.1"), "{text}");
        assert!(!text.contains("transcriptions"), "{text}");
        assert!(!text.contains(KEY), "{text}");
    }

    /// Asks for a real answer: `cargo test -- --ignored the_real_api_hears_nothing`,
    /// with `STT_API_KEY` in the environment or in `.env`.
    #[tokio::test]
    #[ignore = "asks the real API, which needs a key"]
    async fn the_real_api_hears_nothing_in_silence() {
        dotenvy::dotenv().ok();
        let key = std::env::var("STT_API_KEY").expect("STT_API_KEY is not set");
        let model = std::env::var("STT_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_owned());
        let ears = Ears::new(
            reqwest::Client::new(),
            GROQ.to_owned(),
            key.trim().to_owned(),
            model,
        );

        // Five seconds of nothing: 16000 samples a second, two bytes each.
        let length: u32 = 5 * 16_000 * 2;
        let mut sound = Vec::new();
        sound.extend_from_slice(b"RIFF");
        sound.extend_from_slice(&(36 + length).to_le_bytes());
        sound.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        sound.extend_from_slice(&16_000_u32.to_le_bytes());
        sound.extend_from_slice(&32_000_u32.to_le_bytes());
        sound.extend_from_slice(b"\x02\0\x10\0data");
        sound.extend_from_slice(&length.to_le_bytes());
        sound.resize(sound.len() + length as usize, 0);

        assert_eq!(ears.words(sound, "silence.wav").await.unwrap(), "");
    }
}
