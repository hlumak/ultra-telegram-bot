//! Finds songs by name in the catalog of `YouTube` Music.
//!
//! The catalog is asked the way its own website asks it, with the filter that
//! leaves only songs: what comes back is album tracks with their artists,
//! rather than the video clips, lyric videos and re-uploads an ordinary
//! video search is full of. The audio itself is fetched by `downloader`.
//!
//! The address is not a documented one and may change. When it stops
//! answering, the handler searches with `yt-dlp` instead, which knows less
//! about each song but is kept up to date with the site.

use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// Where the website of the catalog sends its searches.
pub const YOUTUBE_MUSIC: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
/// How many songs one search offers: a list short enough to take in at a glance.
pub const MAX_SONGS: usize = 8;
/// The longest query worth sending; nobody names a song at this length.
pub const MAX_QUERY_CHARS: usize = 120;

/// The website's name and version, which the catalog wants to hear.
const CLIENT_NAME: &str = "WEB_REMIX";
const CLIENT_VERSION: &str = "1.20251201.01.00";
/// The website's own filter for "songs only".
const SONGS_ONLY: &str = "EgWKAQIIAWoKEAkQBRAKEAMQBA==";
const SEARCH_TIMEOUT: Duration = Duration::from_secs(10);
/// What a result is called in the answer of the catalog.
const RESULT: &str = "musicResponsiveListItemRenderer";
/// What sets the artists, the album and the length of a song apart.
const SEPARATOR: &str = " • ";
/// The length of a song's id.
const ID_LENGTH: usize = 11;
/// What stands between the artist and the title in the name of a song.
const NAME_SEPARATOR: &str = " – ";

/// A song in the catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    /// What the catalog calls it: eleven letters, digits, `-` and `_`.
    pub id: String,
    pub title: String,
    /// The artists as the catalog writes them; empty when it names none.
    pub artist: String,
    /// In seconds.
    pub duration: Option<u32>,
}

impl Song {
    /// The song in one line: "Artist – Title".
    pub fn name(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{}{NAME_SEPARATOR}{}", self.artist, self.title)
        }
    }

    /// The song `id` whose [`name`](Self::name) is `name`.
    pub fn named(id: &str, name: &str, duration: Option<u32>) -> Self {
        let (artist, title) = name.split_once(NAME_SEPARATOR).unwrap_or(("", name));
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            artist: artist.to_owned(),
            duration,
        }
    }
}

/// The catalog songs are searched in.
pub struct Catalog {
    http: reqwest::Client,
    url: String,
}

impl Catalog {
    pub fn new(http: reqwest::Client, url: String) -> Self {
        Self { http, url }
    }

    /// The songs that match `query`, best first, at most [`MAX_SONGS`].
    pub async fn search(&self, query: &str) -> Result<Vec<Song>> {
        let request = json!({
            "context": {"client": {
                "clientName": CLIENT_NAME,
                "clientVersion": CLIENT_VERSION,
                "hl": "en",
            }},
            "query": query,
            "params": SONGS_ONLY,
        });
        let body = self
            .http
            .post(&self.url)
            .timeout(SEARCH_TIMEOUT)
            .header("content-type", "application/json")
            .header("origin", "https://music.youtube.com")
            .body(request.to_string())
            .send()
            .await
            .context("the catalog did not answer")?
            .error_for_status()
            .context("the catalog refused the search")?
            .bytes()
            .await
            .context("the answer of the catalog broke off")?;
        parse(&body)
    }
}

/// Whether `id` looks like the id of a song, and so is safe to put into an
/// address: ids also arrive from button presses, which anyone can forge.
pub fn is_song_id(id: &str) -> bool {
    id.len() == ID_LENGTH
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// The address of a song, for `yt-dlp`.
pub fn song_url(id: &str) -> String {
    format!("https://music.youtube.com/watch?v={id}")
}

/// The address of the page that lists the songs matching `query`, for `yt-dlp`.
pub fn search_url(query: &str) -> Result<String> {
    let mut url = url::Url::parse("https://music.youtube.com/search")?;
    url.query_pairs_mut().append_pair("q", query);
    url.set_fragment(Some("songs"));
    Ok(url.into())
}

/// A query as it is sent: on one line, without stray spaces, and cut to
/// [`MAX_QUERY_CHARS`].
pub fn tidy_query(query: &str) -> String {
    let words: Vec<&str> = query.split_whitespace().collect();
    words.join(" ").chars().take(MAX_QUERY_CHARS).collect()
}

/// Reads the songs out of an answer of the catalog.
///
/// The results are looked for wherever they are in the answer, since the
/// catalog moves them around; an answer that is not JSON at all is an error,
/// one without songs is an empty list.
pub fn parse(body: &[u8]) -> Result<Vec<Song>> {
    let answer: Value =
        serde_json::from_slice(body).context("the answer of the catalog is unreadable")?;
    let mut songs: Vec<Song> = Vec::new();
    collect(&answer, &mut songs);
    Ok(songs)
}

fn collect(value: &Value, songs: &mut Vec<Song>) {
    if songs.len() >= MAX_SONGS {
        return;
    }
    match value {
        Value::Object(fields) => {
            if let Some(song) = fields.get(RESULT).and_then(read_song) {
                if songs.iter().all(|known| known.id != song.id) {
                    songs.push(song);
                }
                return;
            }
            for field in fields.values() {
                collect(field, songs);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect(item, songs);
            }
        }
        _ => {}
    }
}

/// One result: its first column is the title, its second the artists, the
/// album and the length, set apart by [`SEPARATOR`].
fn read_song(result: &Value) -> Option<Song> {
    let id = result["playlistItemData"]["videoId"].as_str()?;
    if !is_song_id(id) {
        return None;
    }
    let title = column(result, 0);
    if title.is_empty() {
        return None;
    }

    let details = column(result, 1);
    let mut parts: Vec<&str> = details.split(SEPARATOR).map(str::trim).collect();
    let duration = parts.last().and_then(|last| seconds(last));
    if duration.is_some() {
        parts.pop();
    }
    // Without an artist the first part would be the album or the views.
    let artist = if parts.len() > 1 { parts[0] } else { "" };

    Some(Song {
        id: id.to_owned(),
        title,
        artist: artist.to_owned(),
        duration,
    })
}

/// The text of one column of a result, which comes in pieces.
fn column(result: &Value, index: usize) -> String {
    let runs =
        &result["flexColumns"][index]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"];
    let pieces = runs.as_array().map_or_default(Vec::as_slice);
    let text: String = pieces
        .iter()
        .filter_map(|piece| piece["text"].as_str())
        .collect();
    text.trim().to_owned()
}

/// Reads a length written as `3:49` or `1:02:03`.
pub fn seconds(text: &str) -> Option<u32> {
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    parts.iter().try_fold(0_u32, |total, part| {
        let wellformed = !part.is_empty() && part.len() <= 2;
        let number: u32 = part.parse().ok().filter(|_| wellformed)?;
        total.checked_mul(60)?.checked_add(number)
    })
}

/// Writes a length as `3:49`, or as `1:02:03` from an hour up.
pub fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        MAX_QUERY_CHARS, MAX_SONGS, Song, clock, is_song_id, parse, search_url, seconds, song_url,
        tidy_query,
    };

    /// What the catalog answered to "lady gaga the dead dance", cut down to
    /// the fields the bot reads.
    const ANSWER: &[u8] = include_bytes!("fixtures/music_search.json");

    /// A result as the catalog writes it, with the given pieces of its second column.
    fn result(id: &str, title: &str, details: &[&str]) -> Value {
        let runs = |pieces: &[&str]| -> Vec<Value> {
            pieces.iter().map(|piece| json!({"text": piece})).collect()
        };
        json!({"musicResponsiveListItemRenderer": {
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": runs(&[title])}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": runs(details)}}},
            ],
            "playlistItemData": {"videoId": id},
        }})
    }

    fn songs(results: &Value) -> Vec<Song> {
        parse(results.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn songs_are_read_from_a_real_answer() {
        let songs = parse(ANSWER).unwrap();

        assert_eq!(songs.len(), 4);
        assert_eq!(
            songs[0],
            Song {
                id: "uiK5NT9yQBQ".to_owned(),
                title: "The Dead Dance".to_owned(),
                artist: "Lady Gaga".to_owned(),
                duration: Some(229),
            }
        );
        assert_eq!(songs[1].title, "Americano");
        assert_eq!(songs[1].duration, Some(247));
    }

    #[test]
    fn several_artists_stay_together() {
        let details = [
            "Lady Gaga",
            " & ",
            "Bruno Mars",
            " • ",
            "MAYHEM",
            " • ",
            "4:12",
        ];
        let songs = songs(&json!([result(
            "DlFXDl_ROAM",
            "Die With A Smile",
            &details
        )]));

        assert_eq!(songs[0].artist, "Lady Gaga & Bruno Mars");
        assert_eq!(songs[0].name(), "Lady Gaga & Bruno Mars – Die With A Smile");
        assert_eq!(songs[0].duration, Some(252));
    }

    #[test]
    fn a_result_without_an_album_still_has_its_artist() {
        let songs = songs(&json!([result(
            "4x9C31ECfRM",
            "BANG BANG BANG",
            &["BIGBANG", " • ", "17M views", " • ", "4:00"]
        )]));

        assert_eq!(songs[0].artist, "BIGBANG");
        assert_eq!(songs[0].duration, Some(240));
    }

    #[test]
    fn a_result_that_names_no_artist_goes_by_its_title() {
        let lone = songs(&json!([result("aaaaaaaaaaa", "Intro", &["3:05"])]));
        assert_eq!(lone[0].artist, "");
        assert_eq!(lone[0].name(), "Intro");
        assert_eq!(lone[0].duration, Some(185));

        let bare = songs(&json!([result("aaaaaaaaaaa", "Intro", &[])]));
        assert_eq!(bare[0].artist, "");
        assert_eq!(bare[0].duration, None);
    }

    #[test]
    fn results_are_found_wherever_the_answer_keeps_them() {
        let answer = json!({"contents": {"somewhere": [{"new": {"shelf": [
            result("aaaaaaaaaaa", "One", &["A", " • ", "X", " • ", "1:00"]),
            result("bbbbbbbbbbb", "Two", &["B", " • ", "Y", " • ", "2:00"]),
        ]}}]}});

        let titles: Vec<String> = songs(&answer).into_iter().map(|song| song.title).collect();
        assert_eq!(titles, ["One", "Two"]);
    }

    #[test]
    fn broken_results_and_repeats_are_left_out() {
        let answer = json!([
            result("aaaaaaaaaaa", "One", &["A", " • ", "X", " • ", "1:00"]),
            result("aaaaaaaaaaa", "One again", &["A", " • ", "X", " • ", "1:00"]),
            result("too-short", "Bad id", &["A", " • ", "X", " • ", "1:00"]),
            result("has space!!", "Bad id", &["A", " • ", "X", " • ", "1:00"]),
            result("ccccccccccc", "  ", &["A", " • ", "X", " • ", "1:00"]),
            {"musicResponsiveListItemRenderer": {"flexColumns": []}},
        ]);

        let titles: Vec<String> = songs(&answer).into_iter().map(|song| song.title).collect();
        assert_eq!(titles, ["One"]);
    }

    #[test]
    fn the_list_is_capped() {
        let many: Vec<Value> = (0..30)
            .map(|index| result(&format!("song-{index:06}"), "Song", &["A", " • ", "1:00"]))
            .collect();

        assert_eq!(songs(&Value::from(many)).len(), MAX_SONGS);
    }

    #[test]
    fn an_answer_without_songs_is_an_empty_list_and_garbage_is_an_error() {
        assert_eq!(parse(b"{\"contents\":{}}").unwrap(), []);
        assert!(parse(b"<html>Sorry</html>").is_err());
    }

    #[test]
    fn lengths_are_read_and_written() {
        assert_eq!(seconds("3:49"), Some(229));
        assert_eq!(seconds("0:07"), Some(7));
        assert_eq!(seconds("1:02:03"), Some(3723));
        assert_eq!(seconds("MAYHEM"), None);
        assert_eq!(seconds("17M views"), None);
        assert_eq!(seconds("3:"), None);
        assert_eq!(seconds("1:2:3:4"), None);
        assert_eq!(seconds("123:45"), None);
        assert_eq!(seconds("2020"), None);

        assert_eq!(clock(229), "3:49");
        assert_eq!(clock(7), "0:07");
        assert_eq!(clock(3723), "1:02:03");
    }

    #[test]
    fn only_wellformed_ids_pass() {
        assert!(is_song_id("uiK5NT9yQBQ"));
        assert!(is_song_id("-HQppv5eTns"));
        assert!(is_song_id("DlFXDl_ROAM"));
        assert!(!is_song_id(""));
        assert!(!is_song_id("uiK5NT9yQB"));
        assert!(!is_song_id("uiK5NT9yQBQQ"));
        assert!(!is_song_id("uiK5NT9yQB&"));
        assert!(!is_song_id("uiK5NT9yQB "));
        assert!(!is_song_id("їїїїї5"));
    }

    #[test]
    fn addresses_are_built_for_yt_dlp() {
        assert_eq!(
            song_url("uiK5NT9yQBQ"),
            "https://music.youtube.com/watch?v=uiK5NT9yQBQ"
        );
        assert_eq!(
            search_url("AC/DC back in black & more").unwrap(),
            "https://music.youtube.com/search?q=AC%2FDC+back+in+black+%26+more#songs"
        );
    }

    #[test]
    fn a_query_is_tidied_before_it_is_sent() {
        assert_eq!(tidy_query("  the   dead\n dance "), "the dead dance");
        assert_eq!(tidy_query("   "), "");
        let long = "я".repeat(MAX_QUERY_CHARS + 50);
        assert_eq!(tidy_query(&long).chars().count(), MAX_QUERY_CHARS);
    }
}
