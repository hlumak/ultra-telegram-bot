//! Picks the tracks of `SoundCloud` that can stand in for a song `YouTube`
//! does not give.
//!
//! Anyone uploads there, so a search for a song also brings its remixes,
//! slowed copies, covers and other songs of the same artist. A track is taken
//! only when it names the song and its artist, runs as long, and does not call
//! itself another version. No song is better than the wrong one.
//!
//! What labels upload themselves is mostly encrypted or cut to 30 seconds.
//! The list does not tell, so `downloader` tries the tracks in turn and passes
//! over the ones it cannot have in full.

use serde::Deserialize;

use crate::music::Song;

/// What `yt-dlp` is asked to print about each track it finds.
pub const LISTING: &str = "%(.{id,title,uploader,duration})j";

/// How many tracks one search looks through.
const SEARCHED: usize = 10;
/// How many tracks are worth trying for one song.
const MAX_TRIES: usize = 5;
/// By how many seconds a track may differ from the song: uploads lose or gain
/// some silence at the ends.
const MAX_DIFFERENCE: f64 = 7.0;
/// ... and when the artist is not known, so that only the length tells.
const MAX_BLIND_DIFFERENCE: f64 = 2.0;
/// How many words that belong neither to the song nor to its artist the title
/// of a track may have: "Кино" may be "Виктор Цой и группа Кино", but a whole
/// sentence more is something else.
const MAX_EXTRA_WORDS: usize = 4;
/// What a track calls itself when it is not the song as it was released.
/// Written the way [`words`] writes them.
const VERSIONS: [&str; 46] = [
    "8d",
    "acapella",
    "acoustic",
    "along",
    "boosted",
    "bootleg",
    "cover",
    "demo",
    "edit",
    "flip",
    "hardstyle",
    "instrumental",
    "karaoke",
    "live",
    "loop",
    "looped",
    "mashup",
    "mix",
    "nightcore",
    "phonk",
    "piano",
    "prod",
    "remake",
    "remix",
    "reverb",
    "rmx",
    "rework",
    "slowed",
    "sped",
    "speed",
    "tribute",
    "акустика",
    "акустична",
    "акустическая",
    "демо",
    "инструментал",
    "караоке",
    "кавер",
    "концерт",
    "лаив",
    "микс",
    "минус",
    "минусовка",
    "переспив",
    "ремикс",
    "фонк",
];

/// A track found on `SoundCloud`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Found {
    /// A number.
    pub id: String,
    title: String,
    uploader: Option<String>,
    /// In seconds.
    duration: Option<f64>,
}

/// What to give `yt-dlp` to search for `song`.
pub fn search_address(song: &Song) -> String {
    let name = format!("{} {}", song.artist, whole_part(&song.title));
    format!("scsearch{SEARCHED}:{}", name.trim())
}

/// The address of a track, for `yt-dlp`.
pub fn track_address(id: &str) -> String {
    format!("https://api.soundcloud.com/tracks/{id}")
}

/// Reads what `yt-dlp` printed as asked by [`LISTING`]: a track per line.
pub fn listed(output: &str) -> Vec<Found> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .filter(|track: &Found| {
            // The id becomes a part of an address.
            !track.id.is_empty() && track.id.bytes().all(|byte| byte.is_ascii_digit())
        })
        .collect()
}

/// The tracks that can stand in for `song`, the likeliest first.
pub fn stand_ins(song: &Song, found: Vec<Found>) -> Vec<Found> {
    let wanted = Wanted::of(song);
    let mut fitting: Vec<(usize, f64, Found)> = found
        .into_iter()
        .filter_map(|track| {
            let (extra, difference) = wanted.compare(&track)?;
            Some((extra, difference, track))
        })
        .collect();
    fitting.sort_by(|one, other| one.0.cmp(&other.0).then(one.1.total_cmp(&other.1)));
    fitting.truncate(MAX_TRIES);
    fitting.into_iter().map(|(_, _, track)| track).collect()
}

/// A song as the words its stand-in has to have.
struct Wanted {
    /// The title without what stands in brackets.
    title: Vec<String>,
    /// The words of each artist.
    artists: Vec<Vec<String>>,
    /// Every word of the song and its artists.
    all: Vec<String>,
    duration: Option<f64>,
}

impl Wanted {
    fn of(song: &Song) -> Self {
        let whole = whole_part(&song.title);
        let mut title = words(&without_brackets(whole));
        if title.is_empty() {
            title = words(whole);
        }
        let artists = song
            .artist
            .split([',', '&'])
            .map(|name| {
                let mut name = words(name);
                name.retain(|word| word != "the");
                name
            })
            .filter(|name| !name.is_empty())
            .collect();
        let mut all = words(whole);
        all.extend(words(&song.artist));
        Self {
            title,
            artists,
            all,
            duration: song.duration.map(f64::from),
        }
    }

    /// How many words the title of `track` has beyond the song, and by how
    /// many seconds it differs. `None` when it is not the song.
    fn compare(&self, track: &Found) -> Option<(usize, f64)> {
        let title = words(&track.title);
        let uploader = words(track.uploader.as_deref().unwrap_or_default());
        let has = |word: &String| title.contains(word) || uploader.contains(word);

        let named = !self.title.is_empty() && self.title.iter().all(|word| title.contains(word));
        // Half of a name is enough: they are spelled in more ways than one.
        let by_artist = self
            .artists
            .iter()
            .any(|name| name.iter().filter(|word| has(word)).count() * 2 >= name.len());
        let by_artist = by_artist || self.artists.is_empty();
        let same_version = VERSIONS.iter().all(|version| {
            let version = (*version).to_owned();
            self.all.contains(&version) == has(&version)
        });
        let extra = title
            .iter()
            .filter(|word| !self.all.contains(word) && !uploader.contains(word))
            .count();

        let limit = if self.artists.is_empty() {
            MAX_BLIND_DIFFERENCE
        } else {
            MAX_DIFFERENCE
        };
        let difference = (track.duration? - self.duration?).abs();
        let fits =
            named && by_artist && same_version && extra <= MAX_EXTRA_WORDS && difference <= limit;
        fits.then_some((extra, difference))
    }
}

/// A title without the word that was cut short: on a button a long one ends
/// in "…", mid-word more often than not.
fn whole_part(title: &str) -> &str {
    let Some(cut) = title.strip_suffix('…') else {
        return title;
    };
    cut.rsplit_once(char::is_whitespace)
        .map_or(cut, |(whole, _)| whole)
}

/// `title` without what stands in brackets, which one site writes and another
/// does not: "(feat. …)", "[Remastered]".
fn without_brackets(title: &str) -> String {
    let mut depth = 0_usize;
    title
        .chars()
        .filter(|letter| match letter {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

/// The words of `text`, written so that the same word in Ukrainian and in
/// Russian, "Білик" and "Билык", comes out the same.
fn words(text: &str) -> Vec<String> {
    let plain: String = text
        .to_lowercase()
        .chars()
        .filter_map(|letter| match letter {
            '\'' | '’' | 'ʼ' | '`' | 'ь' | 'ъ' => None,
            'ё' | 'є' | 'э' => Some('е'),
            'і' | 'ї' | 'ы' | 'й' => Some('и'),
            'ґ' => Some('г'),
            _ => Some(letter),
        })
        .collect();
    plain
        .split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Found, VERSIONS, listed, search_address, stand_ins, track_address, words};
    use crate::music::Song;

    fn song(artist: &str, title: &str, duration: u32) -> Song {
        Song {
            id: "aaaaaaaaaaa".to_owned(),
            title: title.to_owned(),
            artist: artist.to_owned(),
            duration: Some(duration),
        }
    }

    fn found(id: &str, uploader: &str, title: &str, duration: f64) -> Found {
        Found {
            id: id.to_owned(),
            title: title.to_owned(),
            uploader: Some(uploader.to_owned()),
            duration: Some(duration),
        }
    }

    fn ids(song: &Song, tracks: Vec<Found>) -> Vec<String> {
        let fitting = stand_ins(song, tracks);
        fitting.into_iter().map(|track| track.id).collect()
    }

    /// Whether `track` can stand in for `song`.
    fn fits(song: &Song, uploader: &str, title: &str, duration: f64) -> bool {
        !ids(song, vec![found("1", uploader, title, duration)]).is_empty()
    }

    #[test]
    fn the_song_is_told_from_its_remixes_and_its_live_version() {
        // What SoundCloud answered on 2026-12-24.
        let tracks = vec![
            found("1", "nokotan", "Электрослабость  - Олений Пенис", 183.07),
            found("2", "ЭЛЕКТРОСЛАБОСТЬ", "Олений Пенис", 188.561),
            found(
                "3",
                "prahsanu",
                "электрослабость- олений пенис (skip 50 seconds)",
                235.854,
            ),
            found("4", "Электрослабость", "Олений пенис (Live)", 282.046),
            found(
                "5",
                "ЭЛЕКТРОСЛАБОСТЬ",
                "Олений Пенис (Drum and Bass Remix)",
                182.794,
            ),
            found("6", "DOGGYSTYLNEZ", "Олений Пенис", 190.737),
        ];

        let song = song("ЭЛЕКТРОСЛАБОСТЬ", "Олений Пенис", 189);

        assert_eq!(ids(&song, tracks), ["2", "1"]);
    }

    #[test]
    fn a_plain_title_goes_before_one_with_more_words() {
        let song = song("Кино", "Пачка сигарет", 267);
        let tracks = vec![
            found(
                "1",
                "True_Garcia",
                "Виктор Цой и группа Кино - Пачка сигарет",
                269.4,
            ),
            found("2", "mor", "Кино - Пачка сигарет", 273.2),
            found("3", "Кино", "Пачка сигарет", 266.0),
        ];

        assert_eq!(ids(&song, tracks), ["3", "2", "1"]);
    }

    #[test]
    fn another_length_is_another_recording() {
        let queen = song("Queen", "Bohemian Rhapsody", 355);

        assert!(fits(&queen, "rizky", "Queen - Bohemian Rhapsody", 352.9));
        assert!(!fits(&queen, "Queen", "Bohemian Rhapsody", 30.0));
        assert!(!fits(&queen, "DJ FLUX", "Queen – Bohemian Rhapsody", 327.0));
    }

    #[test]
    fn another_song_or_artist_does_not_fit() {
        let song = song("Жадан і Собаки", "Мадонна", 215);

        assert!(fits(&song, "Жадан i Собаки", "Мадонна", 214.3));
        assert!(!fits(
            &song,
            "Ukrainian Music",
            "Жадан і собаки — «Адідас»",
            215.0
        ));
        assert!(!fits(&song, "Хтось", "Мадонна", 215.0));
    }

    #[test]
    fn the_word_the_is_not_a_name() {
        let song = song("The Weeknd", "Blinding Lights", 202);

        assert!(fits(&song, "someone", "Weeknd - Blinding Lights", 202.0));
        assert!(!fits(&song, "The Others", "Blinding Lights", 202.0));
    }

    #[test]
    fn a_version_that_is_asked_for_is_the_one_to_get() {
        let song = song("Klavdia Petrivna", "Знайди мене (KAVA Remix)", 138);

        assert!(fits(
            &song,
            "KAVA",
            "Klavdia Petrivna - Знайди мене (KAVA Remix)",
            138.0
        ));
        assert!(!fits(&song, "Klavdia Petrivna", "Знайди мене", 138.0));
    }

    #[test]
    fn a_title_that_says_much_more_is_not_the_song() {
        let song = song("Nirvana", "Smells Like Teen Spirit", 302);
        let title = "SMELLS LIKE TEEN SPIRIT - Nirvana - GYM Motivation (Rocky X Lexx Little)";

        assert!(!fits(&song, "Jonas", title, 302.0));
    }

    #[test]
    fn brackets_and_spelling_do_not_get_in_the_way() {
        let duet = song("Ирина Билык", "Мовчати (feat. Скрябін)", 266);
        assert!(fits(&duet, "Марія", "Скрябін&Ірина Білик -Мовчати", 268.3));

        let guards = song("БумБокс", "Вахтерам", 241);
        assert!(fits(&guards, "R.O.G.", "Бумбокс - Вахтёрам", 240.7));

        let apostrophe = song("Хтось", "Памʼять", 200);
        assert!(fits(&apostrophe, "Хтось", "Пам'ять", 200.0));
    }

    #[test]
    fn a_title_cut_on_its_button_is_matched_by_the_words_that_are_whole() {
        let song = song("Lady Gaga & Bruno Mars", "Die With A Smi…", 252);

        assert_eq!(
            search_address(&song),
            "scsearch10:Lady Gaga & Bruno Mars Die With A"
        );
        assert!(fits(
            &song,
            "fan",
            "Lady Gaga, Bruno Mars - Die With A Smile",
            251.0
        ));
    }

    #[test]
    fn a_song_without_an_artist_or_a_length_is_matched_warily() {
        let mut song = song("", "Обійми", 225);
        assert!(fits(&song, "Хтось", "Обійми", 224.0));
        assert!(!fits(&song, "Хтось", "Обійми", 229.0));

        song.duration = None;
        assert!(!fits(&song, "Хтось", "Обійми", 224.0));

        // What is left when the button of the song cannot be found.
        song.title = "…".to_owned();
        song.duration = Some(224);
        assert!(!fits(&song, "Хтось", "Обійми", 224.0));
    }

    #[test]
    fn only_a_few_tracks_are_worth_trying() {
        let tracks = (0..9)
            .map(|id| found(&id.to_string(), "Сплин", "Выхода нет", 228.0))
            .collect();

        assert_eq!(ids(&song("Сплин", "Выхода нет", 228), tracks).len(), 5);
    }

    #[test]
    fn the_listing_of_yt_dlp_is_read() {
        let output = "{\"id\": \"1409666920\", \"title\": \"Выхода нет\", \
                       \"uploader\": \"Сплин\", \"duration\": 227.7}\n\
                      not json\n\
                      {\"id\": \"../1\", \"title\": \"Выхода нет\"}\n\
                      {\"id\": \"7\", \"title\": \"Без імені\", \"uploader\": null}\n";

        let tracks = listed(output);

        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0], found("1409666920", "Сплин", "Выхода нет", 227.7));
        assert_eq!(tracks[1].uploader, None);
        assert_eq!(tracks[1].duration, None);
        assert_eq!(
            track_address(&tracks[0].id),
            "https://api.soundcloud.com/tracks/1409666920"
        );
    }

    #[test]
    fn the_names_of_versions_are_written_as_words_are() {
        for version in VERSIONS {
            assert_eq!(words(version), [version]);
        }
    }
}
