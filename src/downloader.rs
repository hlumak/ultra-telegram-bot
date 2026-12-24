//! Downloads the videos and photos behind the supported links.
//!
//! Two tools do the work: `yt-dlp` fetches videos and songs, and `gallery-dl`
//! fetches photos. The bot keeps its own copies of both, and of `ffmpeg`, in a project
//! folder: it installs what is missing and updates them daily, so nothing but
//! Python has to be on the machine.
//!
//! The tools are where a download's processor time and memory go, so on a small
//! server it matters how they are installed and how many run at once: see
//! [`YT_DLP_PACKAGE`] and [`default_concurrency`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use tracing::{info, warn};
use url::Url;
use yt_dlp::client::deps::LibraryInstaller;
use yt_dlp::executor::Executor;

use crate::media_links;
use crate::music::{self, Song};
use crate::soundcloud;

/// The Bot API refuses uploads larger than this.
const MAX_BYTES: u64 = 50 * 1024 * 1024;
/// ... and photos larger than this.
const MAX_PHOTO_BYTES: u64 = 10 * 1024 * 1024;
/// ... and thumbnails larger than this.
const MAX_COVER_BYTES: u64 = 200 * 1024;
/// How many files one link may turn into: two full albums.
const MAX_FILES: usize = 20;
/// The most downloads that run at once unless `MAX_DOWNLOADS` asks for more.
const MAX_CONCURRENCY: u32 = 3;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(3);
/// Listing the songs that match a query downloads nothing, so it is quick or stuck.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
/// The side of the square cover sent with a song: the most Telegram shows.
const COVER_SIDE: u32 = 320;
const INSTALL_TIMEOUT: Duration = Duration::from_mins(5);
const HTTP_TIMEOUT: Duration = Duration::from_mins(1);
/// A download that fails on a network hiccup is tried again.
const ATTEMPTS: u32 = 3;
/// The sites change often enough to break tools that are a few weeks old.
const UPDATE_EVERY: Duration = Duration::from_hours(24);
const UPDATE_CHECK_EVERY: Duration = Duration::from_hours(1);
const UPDATE_STAMP: &str = ".yt-dlp-updated";
/// Where Deno, the JavaScript runtime `yt-dlp` solves `YouTube`'s puzzles with, is published.
const DENO_RELEASES: &str = "https://github.com/denoland/deno/releases/latest/download";
/// `yt-dlp` asks for a newer Deno now and then, so an old one is replaced at the next start.
const DENO_REFRESH: Duration = Duration::from_hours(24 * 30);
/// Deno's archive is about 45 MB; one several times that is not Deno.
const MAX_DENO_BYTES: u64 = 200 * 1024 * 1024;
/// What `pip` is asked for. The extras are what the standalone build of yt-dlp
/// bundles, so that both behave the same on the sites.
///
/// Installed this way yt-dlp starts several times faster than the standalone
/// build, which unpacks itself into the temporary folder on every run: a
/// download takes about 40% less processor time and 15 MB less memory.
const YT_DLP_PACKAGE: &str = "yt-dlp[default,curl-cffi]";
const GALLERY_DL_PACKAGE: &str = "gallery-dl";
/// The oldest Python the current yt-dlp runs on. On an older one `pip` would
/// quietly settle for a yt-dlp from before the sites last changed.
const MIN_PYTHON: (u32, u32) = (3, 10);
/// Downloads are kept in folders with this prefix until they are sent.
const DOWNLOAD_DIR_PREFIX: &str = "dl-";
/// A free public service that fetches `TikTok` posts from another country.
const THIRD_PARTY_API: &str = "https://www.tikwm.com/api/";

pub struct Settings {
    /// Where the tools live.
    pub libs_dir: PathBuf,
    /// Where downloads are kept until they are sent.
    pub work_dir: PathBuf,
    /// A `cookies.txt` for the sites that only serve logged-in users.
    pub cookies: Option<PathBuf>,
    /// How many downloads may run at once.
    pub max_downloads: u32,
    /// Whether a post `TikTok` blocks in the bot's region may be fetched
    /// through [`THIRD_PARTY_API`], which then gets to see the link.
    pub third_party_fallback: bool,
    /// A proxy to fetch songs from `YouTube` through, as `yt-dlp --proxy` takes
    /// it: the site turns away many servers, which then need a way around.
    pub music_proxy: Option<String>,
}

pub struct Downloader {
    yt_dlp: PathBuf,
    /// Whether `yt_dlp` is the standalone build, which updates itself, rather
    /// than a package in `venv`.
    yt_dlp_is_standalone: bool,
    /// `None` if it could not be installed; `yt-dlp` then looks for one itself.
    ffmpeg: Option<PathBuf>,
    /// `None` if it could not be installed; photos are then unavailable.
    gallery_dl: Option<PathBuf>,
    /// The JavaScript runtime for `yt-dlp`. Installed only along with a
    /// cookies file: a logged-in session is given puzzles by `YouTube` that
    /// an anonymous one is spared.
    deno: Option<PathBuf>,
    /// `None` if the machine has no usable Python.
    venv: Option<Venv>,
    settings: Settings,
    http: reqwest::Client,
    slots: Semaphore,
}

/// A Python environment of the bot's own, where the tools are installed.
struct Venv {
    bin_dir: PathBuf,
}

/// What a link turned into. The files are deleted when this value is dropped.
pub struct Download {
    pub files: Vec<MediaFile>,
    _dir: TempDir,
}

pub struct MediaFile {
    pub path: PathBuf,
    pub kind: FileKind,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration: Option<u32>,
}

/// A song fetched as audio. The files are deleted when this value is dropped.
pub struct Track {
    /// An M4A file, which Telegram plays in its music player.
    pub path: PathBuf,
    /// The cover as a small square JPEG, when the site had one.
    pub cover: Option<PathBuf>,
    pub title: String,
    /// Empty when the site names no artist.
    pub artist: String,
    /// In seconds.
    pub duration: Option<u32>,
    pub source: Source,
    _dir: TempDir,
}

/// Where a song came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The very song that was picked.
    YouTube,
    /// Somebody's upload of the song that was picked, chosen by its name and length.
    SoundCloud,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Photo,
    Video,
    Animation,
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("the file is larger than Telegram accepts from bots")]
    TooLarge,
    #[error("the site does not show this post in the bot's region")]
    RegionBlocked,
    #[error("the site shows this post only to logged-in users")]
    LoginRequired,
    #[error("the site takes the bot's server for a robot and turns it away")]
    Refused,
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// Why a tool failed, as far as its error message tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    RegionBlocked,
    LoginRequired,
    /// The site wants proof that it is not talking to a robot.
    Refused,
    /// A network hiccup: worth another try.
    Transient,
    Other,
}

/// The fields of `yt-dlp --print-json` the bot cares about.
#[derive(Deserialize, Default)]
struct Info {
    width: Option<f64>,
    height: Option<f64>,
    duration: Option<f64>,
}

/// The fields of `yt-dlp --print-json` that describe a song.
#[derive(Deserialize, Default)]
struct SongInfo {
    /// The name of the song, where the site knows it is one.
    track: Option<String>,
    /// The name of the video, which every result has.
    title: Option<String>,
    artist: Option<String>,
    uploader: Option<String>,
    duration: Option<f64>,
}

#[derive(Deserialize)]
struct ThirdPartyReply {
    code: i64,
    #[serde(default)]
    msg: String,
    data: Option<ThirdPartyPost>,
}

#[derive(Deserialize)]
struct ThirdPartyPost {
    /// The video without a watermark.
    play: Option<String>,
    /// Set instead of a video for a photo post.
    images: Option<Vec<String>>,
    duration: Option<f64>,
}

impl Downloader {
    /// Makes sure the tools are in place, downloading whatever is missing.
    /// The first run takes a while: `ffmpeg` is a large download.
    pub async fn install(mut settings: Settings) -> Result<Arc<Self>> {
        tokio::fs::create_dir_all(&settings.libs_dir).await?;
        tokio::fs::create_dir_all(&settings.work_dir).await?;
        // The tools are run from other directories, so they need absolute paths.
        settings.libs_dir = tokio::fs::canonicalize(&settings.libs_dir).await?;
        settings.work_dir = tokio::fs::canonicalize(&settings.work_dir).await?;
        clear_leftovers(&settings.work_dir).await;
        let libs_dir = &settings.libs_dir;
        let installer = LibraryInstaller::new(libs_dir.clone());

        let venv = match Venv::create(libs_dir).await {
            Ok(venv) => Some(venv),
            Err(error) => {
                warn!("no Python environment, photos are switched off: {error:#}");
                None
            }
        };
        let gallery_dl = match &venv {
            Some(venv) => match venv.tool("gallery-dl", GALLERY_DL_PACKAGE).await {
                Ok(path) => Some(path),
                Err(error) => {
                    warn!("cannot install gallery-dl, photos are switched off: {error:#}");
                    None
                }
            },
            None => None,
        };

        let (yt_dlp, yt_dlp_is_standalone) = match yt_dlp_package(venv.as_ref()).await {
            Ok(path) => (path, false),
            Err(error) => {
                warn!("using the standalone yt-dlp, which is slower to start: {error:#}");
                let path = libs_dir.join(yt_dlp::utils::find_executable("yt-dlp"));
                if !path.exists() {
                    info!("installing yt-dlp into {}", libs_dir.display());
                    installer
                        .install_youtube(None)
                        .await
                        .map_err(|error| anyhow!("cannot install yt-dlp: {error}"))?;
                }
                (path, true)
            }
        };

        let ffmpeg = libs_dir.join(yt_dlp::utils::find_executable("ffmpeg"));
        let ffmpeg = if ffmpeg.exists() {
            Some(ffmpeg)
        } else {
            info!("installing ffmpeg into {}", libs_dir.display());
            match installer.install_ffmpeg(None).await {
                Ok(path) => Some(path),
                Err(error) => {
                    warn!("cannot install ffmpeg, some videos may fail: {error}");
                    None
                }
            }
        };

        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .user_agent("Mozilla/5.0")
            .build()
            .context("cannot set up the HTTP client")?;

        let deno = if settings.cookies.is_some() {
            match install_deno(libs_dir, venv.as_ref(), &http).await {
                Ok(path) => Some(path),
                Err(error) => {
                    warn!("cannot install Deno, songs may fail to download: {error:#}");
                    None
                }
            }
        } else {
            None
        };

        info!(
            "downloads are ready, up to {} at once",
            settings.max_downloads
        );
        let downloader = Arc::new(Self {
            yt_dlp,
            yt_dlp_is_standalone,
            ffmpeg,
            gallery_dl,
            deno,
            venv,
            slots: Semaphore::new(settings.max_downloads as usize),
            settings,
            http,
        });
        downloader.keep_updated();
        Ok(downloader)
    }

    /// Downloads what `url` shows: a video, or the photos of a post.
    pub async fn download(&self, url: &Url) -> Result<Download, DownloadError> {
        let _slot = self
            .slots
            .acquire()
            .await
            .context("the downloader is shut down")?;
        let url = self.full_link(url).await;

        // A link that says "photo" is not worth asking yt-dlp about.
        let mut photo_problem = None;
        if media_links::is_photo_post(&url) {
            match self.photos(&url).await {
                Ok(download) => return Ok(download),
                Err(error) => photo_problem = Some(Problem::of(&error)),
            }
        }

        let mut attempt = 1;
        loop {
            let error = match self.video(&url).await {
                Err(DownloadError::Failed(error)) => error,
                outcome => return outcome,
            };
            let mut problem = Problem::of(&error);

            // No video may simply mean the post is made of photos.
            if problem != Problem::RegionBlocked && photo_problem.is_none() {
                match self.photos(&url).await {
                    Ok(download) => return Ok(download),
                    Err(error) => photo_problem = Some(Problem::of(&error)),
                }
            }
            // What stopped the photos says more than "there is no video".
            if let Some(blocker @ (Problem::RegionBlocked | Problem::LoginRequired)) = photo_problem
                && problem == Problem::Other
            {
                problem = blocker;
            }

            match problem {
                Problem::RegionBlocked => return self.around_region_block(&url).await,
                Problem::LoginRequired => return Err(DownloadError::LoginRequired),
                Problem::Transient if attempt < ATTEMPTS => {
                    warn!(%url, attempt, "download failed, trying again: {error:#}");
                    attempt += 1;
                }
                _ => return Err(DownloadError::Failed(error)),
            }
        }
    }

    /// Follows a `pin.it` short link to the pin: `yt-dlp` does not know them.
    async fn full_link(&self, url: &Url) -> Url {
        if url.host_str() != Some("pin.it") {
            return url.clone();
        }
        let landed = async {
            let response = self.http.get(url.clone()).send().await?;
            anyhow::Ok(response.url().clone())
        };
        landed
            .await
            .ok()
            .and_then(|landed| media_links::find(landed.as_str()).into_iter().next())
            .unwrap_or_else(|| url.clone())
    }

    /// Downloads a video with `yt-dlp`, as an MP4 Telegram can play inline.
    async fn video(&self, url: &Url) -> Result<Download, DownloadError> {
        let dir = self.new_dir()?;
        let output = run(
            &self.yt_dlp,
            self.yt_dlp_arguments(url, dir.path()),
            DOWNLOAD_TIMEOUT,
        )
        .await?;

        // Yt-dlp skips a file it knows to be too large and still exits cleanly.
        let Some((path, bytes)) = largest_file(dir.path()).await? else {
            return Err(DownloadError::TooLarge);
        };
        if bytes > MAX_BYTES {
            return Err(DownloadError::TooLarge);
        }

        let info: Info = output
            .lines()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        let video = MediaFile {
            path,
            kind: FileKind::Video,
            width: info.width.and_then(whole),
            height: info.height.and_then(whole),
            duration: info.duration.and_then(whole),
        };
        Ok(Download {
            files: vec![video],
            _dir: dir,
        })
    }

    fn yt_dlp_arguments(&self, url: &Url, dir: &Path) -> Vec<String> {
        let mut arguments: Vec<String> = [
            "--no-playlist",
            "--no-warnings",
            "--no-progress",
            "--print-json",
            "--socket-timeout",
            "15",
            "--max-filesize",
            "50M",
            // H.264 in MP4 plays inline in every Telegram client; HEVC does not.
            "--format-sort",
            "vcodec:h264,res:1080,ext:mp4:m4a",
            "--remux-video",
            "mp4",
        ]
        .map(String::from)
        .into();

        if let Some(ffmpeg) = &self.ffmpeg {
            arguments.extend(["--ffmpeg-location".into(), path_string(ffmpeg)]);
        }
        if let Some(cookies) = &self.settings.cookies {
            arguments.extend(["--cookies".into(), path_string(cookies)]);
        }
        arguments.extend([
            "--output".into(),
            path_string(&dir.join("video.%(ext)s")),
            // Everything after `--` is an address, never an option.
            "--".into(),
            url.to_string(),
        ]);
        arguments
    }

    /// The bot's own `ffmpeg`. `None` if it could not be installed.
    pub fn ffmpeg(&self) -> Option<&Path> {
        self.ffmpeg.as_deref()
    }

    /// The same downloader with the `ffmpeg` at `path`, for tests.
    #[cfg(test)]
    #[must_use]
    pub fn with_ffmpeg(mut self, path: PathBuf) -> Self {
        self.ffmpeg = Some(path);
        self
    }

    /// A downloader for tests whose `yt-dlp` is a script: see what it answers
    /// in `fixtures/yt-dlp.sh`.
    #[cfg(all(test, unix))]
    pub fn turned_away(work_dir: PathBuf) -> Self {
        let mut downloader = Self::without_tools(work_dir);
        downloader.yt_dlp = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/yt-dlp.sh");
        downloader
    }

    /// A downloader whose tools are missing, for tests: whatever it is asked
    /// to fetch fails.
    #[cfg(test)]
    pub fn without_tools(work_dir: PathBuf) -> Self {
        Self {
            yt_dlp: work_dir.join("no-yt-dlp-here"),
            yt_dlp_is_standalone: false,
            ffmpeg: None,
            gallery_dl: None,
            deno: None,
            venv: None,
            settings: Settings {
                libs_dir: work_dir.clone(),
                work_dir,
                cookies: None,
                max_downloads: 1,
                third_party_fallback: false,
                music_proxy: None,
            },
            http: reqwest::Client::new(),
            slots: Semaphore::new(1),
        }
    }

    /// Downloads a song of the catalog as audio, with its cover, for Telegram's
    /// music player. Its id must have passed [`music::is_song_id`].
    ///
    /// When `YouTube` does not give the song, a track of `SoundCloud` may stand
    /// in for it; when none does, the error says what `YouTube` answered.
    pub async fn song(&self, song: &Song) -> Result<Track, DownloadError> {
        let _slot = self
            .slots
            .acquire()
            .await
            .context("the downloader is shut down")?;

        let refusal = match self.youtube_song(&song.id).await {
            Err(DownloadError::TooLarge) => return Err(DownloadError::TooLarge),
            Err(refusal) => refusal,
            done => return done,
        };
        match self.soundcloud_song(song).await {
            Ok(Some(track)) => Ok(track),
            Ok(None) => {
                info!(id = song.id, "SoundCloud has no such song in full either");
                Err(refusal)
            }
            Err(error) => {
                warn!(id = song.id, "SoundCloud did not help: {error:#}");
                Err(refusal)
            }
        }
    }

    async fn youtube_song(&self, id: &str) -> Result<Track, DownloadError> {
        let mut attempt = 1;
        loop {
            let dir = self.new_dir()?;
            let arguments = self.youtube_arguments(id, dir.path());
            let error = match self.track(arguments, dir, None).await {
                Err(DownloadError::Failed(error)) => error,
                outcome => return outcome,
            };
            match Problem::of(&error) {
                Problem::Refused => {
                    warn!(id, "the site turned the download away: {error:#}");
                    return Err(DownloadError::Refused);
                }
                Problem::RegionBlocked => return Err(DownloadError::RegionBlocked),
                Problem::LoginRequired => return Err(DownloadError::LoginRequired),
                Problem::Transient if attempt < ATTEMPTS => {
                    warn!(id, attempt, "download failed, trying again: {error:#}");
                    attempt += 1;
                }
                _ => return Err(DownloadError::Failed(error)),
            }
        }
    }

    /// Looks for `song` on `SoundCloud` and downloads the first track that can
    /// stand in for it. `None` when there is none to be had in full.
    async fn soundcloud_song(&self, song: &Song) -> Result<Option<Track>> {
        // Nothing tells the song from its other versions without its length.
        if song.duration.is_none() {
            return Ok(None);
        }
        let arguments = [
            "--flat-playlist".to_owned(),
            "--no-warnings".to_owned(),
            "--socket-timeout".to_owned(),
            "15".to_owned(),
            "--print".to_owned(),
            soundcloud::LISTING.to_owned(),
            "--".to_owned(),
            soundcloud::search_address(song),
        ];
        let output = run(&self.yt_dlp, arguments, SEARCH_TIMEOUT).await?;

        for found in soundcloud::stand_ins(song, soundcloud::listed(&output)) {
            let dir = self.new_dir()?;
            let arguments = self.soundcloud_arguments(&found.id, dir.path());
            match self.track(arguments, dir, Some(song)).await {
                Ok(track) => {
                    info!(id = song.id, track = found.id, "found on SoundCloud");
                    return Ok(Some(track));
                }
                // Encrypted, or only a preview: common, and the next one may do.
                Err(error) => info!(track = found.id, "passing over a track: {error:#}"),
            }
        }
        Ok(None)
    }

    /// Runs `yt-dlp` with `arguments`, which make it put a song into `dir`. The
    /// song goes by the names of `known`, or else by those the site gives it.
    async fn track(
        &self,
        arguments: Vec<String>,
        dir: TempDir,
        known: Option<&Song>,
    ) -> Result<Track, DownloadError> {
        let output = run(&self.yt_dlp, arguments, DOWNLOAD_TIMEOUT).await?;

        // Yt-dlp skips a file it knows to be too large and still exits cleanly.
        let path = dir.path().join("audio.m4a");
        let bytes = match tokio::fs::metadata(&path).await {
            Ok(metadata) => metadata.len(),
            Err(_) => return Err(DownloadError::TooLarge),
        };
        if bytes > MAX_BYTES {
            return Err(DownloadError::TooLarge);
        }

        let info: SongInfo = output
            .lines()
            .find_map(|line| serde_json::from_str(line).ok())
            .unwrap_or_default();
        let duration = info.duration.and_then(whole);
        let (title, artist, source) = if let Some(song) = known {
            (song.title.clone(), song.artist.clone(), Source::SoundCloud)
        } else {
            let (title, artist) = info.names();
            (title, artist, Source::YouTube)
        };
        // Whoever saves the song from the chat gets a file with a name that says what it is.
        let named = dir.path().join(song_file_name(&title, &artist));
        let path = match tokio::fs::rename(&path, &named).await {
            Ok(()) => named,
            Err(_) => path,
        };
        let mut cover = dir.path().join("audio.jpg");
        if source == Source::SoundCloud && cover.exists() {
            let small = dir.path().join("cover.jpg");
            if let Err(error) = self.shrink_cover(&cover, &small).await {
                info!("a song goes without its cover: {error:#}");
            }
            cover = small;
        }
        let has_cover = tokio::fs::metadata(&cover)
            .await
            .is_ok_and(|metadata| metadata.len() > 0 && metadata.len() <= MAX_COVER_BYTES);
        Ok(Track {
            path,
            cover: has_cover.then_some(cover),
            title,
            artist,
            duration,
            source,
            _dir: dir,
        })
    }

    /// Makes a cover of the picture at `path`. `yt-dlp` does it by itself, but
    /// only to a picture it converts, and those of `SoundCloud` are JPEG already.
    async fn shrink_cover(&self, path: &Path, cover: &Path) -> Result<()> {
        let ffmpeg = self.ffmpeg.as_ref().context("ffmpeg is not installed")?;
        let arguments = [
            "-loglevel".to_owned(),
            "error".to_owned(),
            "-i".to_owned(),
            path_string(path),
            "-vf".to_owned(),
            cover_filter(),
            "-q:v".to_owned(),
            "4".to_owned(),
            path_string(cover),
        ];
        run(ffmpeg, arguments, DOWNLOAD_TIMEOUT).await.map(drop)
    }

    /// What makes `yt-dlp` save the audio in one of `formats` into `dir`, with
    /// its cover. The address is still to be added.
    fn audio_arguments(&self, formats: &str, dir: &Path) -> Vec<String> {
        let mut arguments: Vec<String> = [
            "--no-playlist",
            "--no-warnings",
            "--no-progress",
            "--print-json",
            "--socket-timeout",
            "15",
            "--max-filesize",
            "50M",
            "--extract-audio",
            "--audio-format",
            "m4a",
            "--write-thumbnail",
            "--convert-thumbnails",
            "jpg",
        ]
        .map(String::from)
        .into();

        arguments.extend([
            "--postprocessor-args".into(),
            format!("ThumbnailsConvertor+ffmpeg_o:-vf {} -q:v 4", cover_filter()),
        ]);
        if let Some(ffmpeg) = &self.ffmpeg {
            arguments.extend(["--ffmpeg-location".into(), path_string(ffmpeg)]);
        }
        arguments.extend([
            "--format".into(),
            formats.into(),
            "--output".into(),
            path_string(&dir.join("audio.%(ext)s")),
        ]);
        arguments
    }

    fn youtube_arguments(&self, id: &str, dir: &Path) -> Vec<String> {
        // The site's own AAC goes into the file as it is: nothing is encoded
        // again, which a small server would feel.
        let mut arguments = self.audio_arguments("bestaudio[ext=m4a]/bestaudio/best", dir);
        arguments.push("--embed-metadata".into());
        if let Some(cookies) = &self.settings.cookies {
            arguments.extend(["--cookies".into(), path_string(cookies)]);
        }
        if let Some(proxy) = &self.settings.music_proxy {
            arguments.extend(["--proxy".into(), proxy.clone()]);
        }
        if let Some(deno) = &self.deno {
            arguments.extend([
                "--js-runtimes".into(),
                format!("deno:{}", path_string(deno)),
            ]);
        }
        // Everything after `--` is an address, never an option.
        arguments.extend(["--".into(), music::song_url(id)]);
        arguments
    }

    /// No names are written into the file: they would be the uploader's, not
    /// the artist's.
    fn soundcloud_arguments(&self, id: &str, dir: &Path) -> Vec<String> {
        // A preview is 30 seconds of a song that only subscribers hear in full.
        let formats = "bestaudio[ext=m4a][format_id!*=preview]/bestaudio[format_id!*=preview]";
        let mut arguments = self.audio_arguments(formats, dir);
        arguments.extend(["--".into(), soundcloud::track_address(id)]);
        arguments
    }

    /// Lists the songs that match `query` with `yt-dlp`: slower than the
    /// catalog's own search and without artists or lengths, but it keeps
    /// working when the site changes, since the tool is updated daily.
    pub async fn find_songs(&self, query: &str) -> Result<Vec<Song>> {
        let arguments = [
            "--flat-playlist".to_owned(),
            "--playlist-end".to_owned(),
            music::MAX_SONGS.to_string(),
            "--no-warnings".to_owned(),
            "--socket-timeout".to_owned(),
            "15".to_owned(),
            "--print".to_owned(),
            "%(id)s\t%(title)s".to_owned(),
            "--".to_owned(),
            music::search_url(query)?,
        ];
        let output = run(&self.yt_dlp, arguments, SEARCH_TIMEOUT).await?;
        Ok(listed_songs(&output))
    }

    /// Downloads the photos of a post with `gallery-dl`.
    async fn photos(&self, url: &Url) -> Result<Download> {
        let gallery_dl = self
            .gallery_dl
            .as_ref()
            .context("gallery-dl is not installed")?;
        let dir = self.new_dir()?;
        let outcome = run(
            gallery_dl,
            self.gallery_dl_arguments(url, dir.path()),
            DOWNLOAD_TIMEOUT,
        )
        .await;

        // A post that failed half-way still has photos worth sending.
        let files = media_files(dir.path()).await?;
        if files.is_empty() {
            outcome?;
            bail!("gallery-dl found nothing to download");
        }
        Ok(Download { files, _dir: dir })
    }

    fn gallery_dl_arguments(&self, url: &Url, dir: &Path) -> Vec<String> {
        let mut arguments: Vec<String> = [
            "--config-ignore",
            "--quiet",
            // Keep the files in download order, which is the order of the post.
            "--no-mtime",
            "--filesize-max",
            "50M",
            // Videos are yt-dlp's job; a slideshow's soundtrack is not sent.
            "-o",
            "extractor.tiktok.videos=false",
            "-o",
            "extractor.tiktok.audio=false",
            "-o",
            "extractor.pinterest.videos=false",
        ]
        .map(String::from)
        .into();

        arguments.extend(["--range".into(), format!("1-{MAX_FILES}")]);
        if let Some(cookies) = &self.settings.cookies {
            arguments.extend(["--cookies".into(), path_string(cookies)]);
        }
        arguments.extend([
            "--directory".into(),
            path_string(dir),
            "--".into(),
            url.to_string(),
        ]);
        arguments
    }

    /// The last resort for a `TikTok` post the bot's own region may not see.
    async fn around_region_block(&self, url: &Url) -> Result<Download, DownloadError> {
        if !self.settings.third_party_fallback || !media_links::is_tiktok(url) {
            return Err(DownloadError::RegionBlocked);
        }
        self.via_third_party(url).await.map_err(|error| {
            warn!(%url, "the third-party fallback failed: {error:#}");
            DownloadError::RegionBlocked
        })
    }

    async fn via_third_party(&self, url: &Url) -> Result<Download> {
        let request =
            Url::parse_with_params(THIRD_PARTY_API, [("url", url.as_str()), ("hd", "1")])?;
        let body = self
            .http
            .get(request)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        let reply: ThirdPartyReply = serde_json::from_slice(&body)?;
        ensure!(reply.code == 0, "the service answered: {}", reply.msg);
        let post = reply.data.context("the service sent no data")?;

        let dir = self.new_dir()?;
        let mut files = Vec::new();
        let images = post.images.unwrap_or_default();
        if images.is_empty() {
            let path = dir.path().join("video.mp4");
            let link = post.play.context("the service sent no video")?;
            self.fetch(&link, &path, MAX_BYTES).await?;
            files.push(MediaFile {
                path,
                kind: FileKind::Video,
                width: None,
                height: None,
                duration: post.duration.and_then(whole),
            });
        }
        for (index, link) in images.iter().take(MAX_FILES).enumerate() {
            let path = dir.path().join(format!("{index:03}.jpg"));
            self.fetch(link, &path, MAX_PHOTO_BYTES).await?;
            files.push(MediaFile::plain(path, FileKind::Photo));
        }
        Ok(Download { files, _dir: dir })
    }

    /// Saves the file behind `link`, which came from an outside service and is
    /// trusted accordingly: it must be a public HTTPS address of a sane size.
    async fn fetch(&self, link: &str, path: &Path, limit: u64) -> Result<()> {
        let link = Url::parse(link)?;
        let public = link.scheme() == "https" && matches!(link.host(), Some(url::Host::Domain(_)));
        ensure!(public, "refusing to fetch {link}");

        let mut response = self.http.get(link).send().await?.error_for_status()?;
        let mut file = tokio::fs::File::create(path).await?;
        let mut written = 0;
        while let Some(chunk) = response.chunk().await? {
            written += chunk.len() as u64;
            ensure!(written <= limit, "the file is larger than {limit} bytes");
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }

    fn new_dir(&self) -> Result<TempDir> {
        tempfile::Builder::new()
            .prefix(DOWNLOAD_DIR_PREFIX)
            .tempdir_in(&self.settings.work_dir)
            .context("cannot create a download folder")
    }

    /// Updates the tools in the background once a day, for as long as the bot runs.
    fn keep_updated(self: &Arc<Self>) {
        let downloader = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                downloader.update_if_stale().await;
                tokio::time::sleep(UPDATE_CHECK_EVERY).await;
            }
        });
    }

    async fn update_if_stale(&self) {
        let stamp = self.settings.libs_dir.join(UPDATE_STAMP);
        let fresh = tokio::fs::metadata(&stamp)
            .await
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|updated| elapsed_since(updated) < UPDATE_EVERY);
        if fresh {
            return;
        }

        // Hold every slot: a tool must not be replaced under a running download.
        let Ok(_all_slots) = self.slots.acquire_many(self.settings.max_downloads).await else {
            return;
        };
        let mut packages = Vec::new();
        if self.yt_dlp_is_standalone {
            match run(&self.yt_dlp, ["--update"], INSTALL_TIMEOUT).await {
                Ok(output) => info!(
                    "yt-dlp update check: {}",
                    output.lines().last().unwrap_or_default()
                ),
                Err(error) => warn!("yt-dlp update failed: {error:#}"),
            }
        } else {
            packages.push(YT_DLP_PACKAGE);
        }
        if self.gallery_dl.is_some() {
            packages.push(GALLERY_DL_PACKAGE);
        }
        if let Some(venv) = &self.venv
            && !packages.is_empty()
        {
            packages.insert(0, "--upgrade");
            match venv.pip_install(&packages).await {
                Ok(()) => info!("the download tools are up to date"),
                Err(error) => warn!("updating the download tools failed: {error:#}"),
            }
        }
        // Stamped even after a failure, so a broken update is not retried every hour.
        touch(&stamp).await;
    }
}

impl MediaFile {
    fn plain(path: PathBuf, kind: FileKind) -> Self {
        Self {
            path,
            kind,
            width: None,
            height: None,
            duration: None,
        }
    }
}

impl SongInfo {
    /// The title and the artist to show. A video that is not a catalog song
    /// has neither a track nor an artist: its own name then says it all, and
    /// the uploader is not passed off as the artist.
    fn names(self) -> (String, String) {
        let clean = |text: Option<String>| {
            text.map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty())
        };
        let artist = clean(self.artist);
        match clean(self.track) {
            Some(track) => {
                let artist = artist.or_else(|| clean(self.uploader));
                (track, artist.unwrap_or_default())
            }
            None => (
                clean(self.title).unwrap_or_else(|| "Audio".to_owned()),
                artist.unwrap_or_default(),
            ),
        }
    }
}

/// What `ffmpeg` does to the picture of a song: its square cover is in the
/// middle of a wide frame.
fn cover_filter() -> String {
    format!("crop=ih:ih,scale={COVER_SIDE}:{COVER_SIDE}")
}

/// The name of the file a song is sent as: "Artist - Title.m4a", without
/// the characters a file system would refuse and of a length any accepts.
fn song_file_name(title: &str, artist: &str) -> String {
    const MAX_CHARS: usize = 80;
    const FORBIDDEN: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

    let name = if artist.is_empty() {
        title.to_owned()
    } else {
        format!("{artist} - {title}")
    };
    let clean: String = name
        .chars()
        .map(|letter| {
            if FORBIDDEN.contains(&letter) || letter.is_control() {
                ' '
            } else {
                letter
            }
        })
        .collect();
    let words: Vec<&str> = clean.split_whitespace().collect();
    let short: String = words.join(" ").chars().take(MAX_CHARS).collect();
    let short = short.trim().trim_matches('.').trim();
    if short.is_empty() {
        "audio.m4a".to_owned()
    } else {
        format!("{short}.m4a")
    }
}

/// Reads what `find_songs` asks `yt-dlp` to print: an id, a tab and a title per line.
fn listed_songs(output: &str) -> Vec<Song> {
    let mut songs: Vec<Song> = Vec::new();
    for line in output.lines() {
        let Some((id, title)) = line.split_once('\t') else {
            continue;
        };
        let (id, title) = (id.trim(), title.trim());
        let known = songs.iter().any(|song| song.id == id);
        if !music::is_song_id(id) || title.is_empty() || title == "NA" || known {
            continue;
        }
        songs.push(Song {
            id: id.to_owned(),
            title: title.to_owned(),
            artist: String::new(),
            duration: None,
        });
    }
    songs.truncate(music::MAX_SONGS);
    songs
}

impl FileKind {
    fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "jpg" | "jpeg" | "png" | "webp" => Some(Self::Photo),
            "mp4" | "mov" | "m4v" | "webm" => Some(Self::Video),
            "gif" => Some(Self::Animation),
            _ => None,
        }
    }

    fn max_bytes(self) -> u64 {
        match self {
            Self::Photo => MAX_PHOTO_BYTES,
            Self::Video | Self::Animation => MAX_BYTES,
        }
    }
}

impl Problem {
    fn of(error: &anyhow::Error) -> Self {
        Self::of_message(&format!("{error:#}"))
    }

    fn of_message(message: &str) -> Self {
        const REGION_BLOCKED: [&str; 2] = ["status code 10231", "region locked"];
        // Both kinds of apostrophe: the site writes the curly one.
        const REFUSED: [&str; 2] = ["you’re not a bot", "you're not a bot"];
        const LOGIN_REQUIRED: [&str; 6] = [
            "confirm your age",
            "401 unauthorized",
            "login required",
            "requiring login",
            "log in for access",
            "you do not have permission",
        ];
        const TRANSIENT: [&str; 7] = [
            "could not resolve host",
            "timed out",
            "timeout",
            "connection reset",
            "connection refused",
            "curl: (",
            "http error 5",
        ];

        let message = message.to_ascii_lowercase();
        let says = |markers: &[&str]| markers.iter().any(|marker| message.contains(marker));
        if says(&REGION_BLOCKED) {
            Self::RegionBlocked
        } else if says(&REFUSED) {
            Self::Refused
        } else if says(&LOGIN_REQUIRED) {
            Self::LoginRequired
        } else if says(&TRANSIENT) {
            Self::Transient
        } else {
            Self::Other
        }
    }
}

impl Venv {
    /// Opens the environment under `libs_dir`, creating it on the first run.
    async fn create(libs_dir: &Path) -> Result<Self> {
        let home = libs_dir.join("python");
        let venv = Self {
            bin_dir: home.join(if cfg!(windows) { "Scripts" } else { "bin" }),
        };
        if !venv.python().exists() {
            info!("creating a Python environment in {}", home.display());
            let python = if cfg!(windows) { "python" } else { "python3" };
            run(
                python,
                ["-m".into(), "venv".into(), path_string(&home)],
                INSTALL_TIMEOUT,
            )
            .await
            .context("Python 3 with its venv module is needed")?;
        }
        Ok(venv)
    }

    fn python(&self) -> PathBuf {
        self.bin_dir.join(yt_dlp::utils::find_executable("python"))
    }

    /// The path of `tool`, installing the `package` it comes in if it is missing.
    async fn tool(&self, tool: &str, package: &str) -> Result<PathBuf> {
        let path = self.bin_dir.join(yt_dlp::utils::find_executable(tool));
        if !path.exists() {
            info!("installing {tool} into {}", self.bin_dir.display());
            self.pip_install(&[package]).await?;
            ensure!(path.exists(), "pip did not produce {}", path.display());
        }
        Ok(path)
    }

    async fn pip_install(&self, what: &[&str]) -> Result<()> {
        let mut arguments = vec![
            "-m",
            "pip",
            "install",
            "--quiet",
            "--disable-pip-version-check",
            // Nothing is installed twice, so a cache would only fill the disk.
            "--no-cache-dir",
        ];
        arguments.extend(what);
        run(self.python(), arguments, INSTALL_TIMEOUT)
            .await
            .map(drop)
    }

    async fn python_is_at_least(&self, (major, minor): (u32, u32)) -> bool {
        let check = format!("import sys; sys.exit(sys.version_info < ({major}, {minor}))");
        run(self.python(), ["-c", &check], INSTALL_TIMEOUT)
            .await
            .is_ok()
    }
}

/// The yt-dlp installed as a package in `venv`, which is the one to prefer.
async fn yt_dlp_package(venv: Option<&Venv>) -> Result<PathBuf> {
    let venv = venv.context("there is no Python environment")?;
    let path = venv.bin_dir.join(yt_dlp::utils::find_executable("yt-dlp"));
    if path.exists() {
        return Ok(path);
    }
    let (major, minor) = MIN_PYTHON;
    ensure!(
        venv.python_is_at_least(MIN_PYTHON).await,
        "the yt-dlp package needs Python {major}.{minor} or newer"
    );
    venv.tool("yt-dlp", YT_DLP_PACKAGE).await
}

/// The archive of Deno for this machine, if Deno is built for it.
fn deno_archive() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("deno-x86_64-unknown-linux-gnu.zip"),
        ("linux", "aarch64") => Some("deno-aarch64-unknown-linux-gnu.zip"),
        ("windows", "x86_64") => Some("deno-x86_64-pc-windows-msvc.zip"),
        ("macos", "x86_64") => Some("deno-x86_64-apple-darwin.zip"),
        ("macos", "aarch64") => Some("deno-aarch64-apple-darwin.zip"),
        _ => None,
    }
}

/// The path of Deno under `libs_dir`, downloading it when it is missing or
/// old. An old one still serves when a newer cannot be had.
async fn install_deno(
    libs_dir: &Path,
    venv: Option<&Venv>,
    http: &reqwest::Client,
) -> Result<PathBuf> {
    let path = libs_dir.join(yt_dlp::utils::find_executable("deno"));
    let age = tokio::fs::metadata(&path)
        .await
        .and_then(|metadata| metadata.modified())
        .map(elapsed_since);
    if age.as_ref().is_ok_and(|age| *age < DENO_REFRESH) {
        return Ok(path);
    }

    info!("installing Deno into {}", libs_dir.display());
    match download_deno(libs_dir, &path, venv, http).await {
        Ok(()) => Ok(path),
        Err(error) if age.is_ok() => {
            warn!("keeping the old Deno, a newer one did not install: {error:#}");
            Ok(path)
        }
        Err(error) => Err(error),
    }
}

async fn download_deno(
    libs_dir: &Path,
    path: &Path,
    venv: Option<&Venv>,
    http: &reqwest::Client,
) -> Result<()> {
    let archive = deno_archive().context("Deno is not built for this machine")?;
    // Python unpacks the archive: it is there anyway, and spares the bot a library.
    let venv = venv.context("unpacking Deno takes the Python environment")?;

    let zip = libs_dir.join("deno.zip");
    let downloaded = async {
        let mut response = http
            .get(format!("{DENO_RELEASES}/{archive}"))
            .timeout(INSTALL_TIMEOUT)
            .send()
            .await?
            .error_for_status()?;
        let mut file = tokio::fs::File::create(&zip).await?;
        let mut written = 0;
        while let Some(chunk) = response.chunk().await? {
            written += chunk.len() as u64;
            ensure!(written <= MAX_DENO_BYTES, "the archive is too large");
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        anyhow::Ok(())
    };
    let unpacked = match downloaded.await {
        Ok(()) => {
            let arguments = [
                "-m".to_owned(),
                "zipfile".to_owned(),
                "-e".to_owned(),
                path_string(&zip),
                path_string(libs_dir),
            ];
            run(venv.python(), arguments, INSTALL_TIMEOUT)
                .await
                .map(drop)
        }
        Err(error) => Err(error.context("cannot download Deno")),
    };
    let _ = tokio::fs::remove_file(&zip).await;
    unpacked?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).await?;
    }
    ensure!(path.exists(), "the archive had no {}", path.display());
    Ok(())
}

/// How many downloads to run at once unless the settings say otherwise: one
/// per processor, because a download keeps a processor busy and takes about
/// 70 MB of memory while yt-dlp runs.
pub fn default_concurrency() -> u32 {
    let processors = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    u32::try_from(processors)
        .unwrap_or(MAX_CONCURRENCY)
        .min(MAX_CONCURRENCY)
}

/// Deletes the downloads that a run which was killed half-way left behind.
async fn clear_leftovers(work_dir: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(work_dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let ours = entry
            .file_name()
            .to_string_lossy()
            .starts_with(DOWNLOAD_DIR_PREFIX);
        if ours && let Err(error) = tokio::fs::remove_dir_all(entry.path()).await {
            warn!("cannot delete {}: {error}", entry.path().display());
        }
    }
}

/// Runs a program to the end and returns what it printed.
async fn run<I, S>(program: impl Into<PathBuf>, arguments: I, timeout: Duration) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let program = program.into();
    let name = program.file_name().map_or_else(
        || "program".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    let output = Executor::new(program, arguments, timeout)
        .execute()
        .await
        .map_err(|error| anyhow!("{name} failed: {error}"))?;
    Ok(output.stdout)
}

/// The biggest finished file in `dir` and its size: the video, as opposed to
/// leftovers such as `.part` files.
async fn largest_file(dir: &Path) -> Result<Option<(PathBuf, u64)>> {
    let mut entries = tokio::fs::read_dir(dir).await?;
    let mut largest: Option<(PathBuf, u64)> = None;

    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let metadata = entry.metadata().await?;
        let unfinished = path
            .extension()
            .is_some_and(|ext| ext == "part" || ext == "ytdl");
        if !metadata.is_file() || unfinished {
            continue;
        }
        if largest
            .as_ref()
            .is_none_or(|(_, bytes)| metadata.len() > *bytes)
        {
            largest = Some((path, metadata.len()));
        }
    }
    Ok(largest)
}

/// The photos, videos and animations in `dir` that Telegram will accept, in the
/// order they were downloaded.
async fn media_files(dir: &Path) -> Result<Vec<MediaFile>> {
    let mut entries = tokio::fs::read_dir(dir).await?;
    let mut found = Vec::new();

    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let metadata = entry.metadata().await?;
        let Some(kind) = FileKind::of(&path).filter(|_| metadata.is_file()) else {
            continue;
        };
        if metadata.len() == 0 || metadata.len() > kind.max_bytes() {
            warn!("leaving out {}: {} bytes", path.display(), metadata.len());
            continue;
        }
        found.push((metadata.modified()?, path, kind));
    }

    found.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    Ok(found
        .into_iter()
        .take(MAX_FILES)
        .map(|(_, path, kind)| MediaFile::plain(path, kind))
        .collect())
}

/// Creates the file or moves its modification time to now.
async fn touch(path: &Path) {
    if let Err(error) = tokio::fs::write(path, b"").await {
        warn!("cannot write {}: {error}", path.display());
    }
}

fn elapsed_since(time: SystemTime) -> Duration {
    SystemTime::now().duration_since(time).unwrap_or_default()
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Rounds a positive, finite number from the metadata to a whole one.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole(value: f64) -> Option<u32> {
    (value.is_finite() && value >= 1.0 && value <= f64::from(u32::MAX))
        .then(|| value.round() as u32)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[cfg(unix)]
    use super::{DownloadError, Source, Track};
    use super::{
        Downloader, FileKind, Info, MAX_CONCURRENCY, Problem, SongInfo, ThirdPartyReply,
        clear_leftovers, default_concurrency, largest_file, listed_songs, media_files,
        song_file_name, whole,
    };
    use crate::music::Song;

    #[test]
    fn metadata_numbers_are_rounded_and_nonsense_is_dropped() {
        assert_eq!(whole(21.4), Some(21));
        assert_eq!(whole(1280.0), Some(1280));
        assert_eq!(whole(0.0), None);
        assert_eq!(whole(-5.0), None);
        assert_eq!(whole(f64::NAN), None);
    }

    #[test]
    fn metadata_is_read_from_yt_dlp_json() {
        let json = r#"{"id":"1","width":576,"height":1024,"duration":21.03,"title":"x"}"#;
        let info: Info = serde_json::from_str(json).unwrap();
        assert_eq!(info.width.and_then(whole), Some(576));
        assert_eq!(info.height.and_then(whole), Some(1024));
        assert_eq!(info.duration.and_then(whole), Some(21));

        let sparse: Info = serde_json::from_str(r#"{"id":"1","duration":null}"#).unwrap();
        assert_eq!(sparse.duration.and_then(whole), None);
    }

    #[test]
    fn failures_are_told_apart_by_their_message() {
        let problem = Problem::of_message;
        assert_eq!(
            problem("ERROR: [TikTok] 77: Video not available, status code 10231; please report"),
            Problem::RegionBlocked
        );
        assert_eq!(
            problem("[tiktok][error] https://…: Region locked - Try downloading with a VPN"),
            Problem::RegionBlocked
        );
        assert_eq!(
            problem("Failed to perform, curl: (6) Could not resolve host: www.tiktok.com"),
            Problem::Transient
        );
        assert_eq!(
            problem("HTTP Error 503: Service Unavailable"),
            Problem::Transient
        );
        assert_eq!(
            problem("[instagram][error] HttpError: '401 Unauthorized' for 'https://…'"),
            Problem::LoginRequired
        );
        assert_eq!(
            problem("ERROR: [TikTok] 1: You do not have permission to view this post. Log into"),
            Problem::LoginRequired
        );
        assert_eq!(
            problem("ERROR: [youtube] uiK5NT9yQBQ: Sign in to confirm you’re not a bot. Use"),
            Problem::Refused
        );
        assert_eq!(
            problem("ERROR: [youtube] x: Sign in to confirm you're not a bot. This helps"),
            Problem::Refused
        );
        assert_eq!(
            problem("ERROR: [youtube] x: Sign in to confirm your age. This video may be"),
            Problem::LoginRequired
        );
        assert_eq!(problem("ERROR: Unsupported URL: https://…"), Problem::Other);
        assert_eq!(problem("There is no video in this post"), Problem::Other);
        assert_eq!(problem("HTTP Error 404: Not Found"), Problem::Other);
    }

    #[test]
    fn a_song_is_named_by_its_track_and_artist() {
        let info: SongInfo = serde_json::from_str(
            r#"{"id":"uiK5NT9yQBQ","title":"The Dead Dance","track":"The Dead Dance",
                "artist":"Lady Gaga","uploader":"Lady Gaga","duration":229,"ext":"m4a"}"#,
        )
        .unwrap();
        assert_eq!(info.duration.and_then(whole), Some(229));
        assert_eq!(
            info.names(),
            ("The Dead Dance".to_owned(), "Lady Gaga".to_owned())
        );
    }

    #[test]
    fn a_track_without_an_artist_takes_the_uploader() {
        let info: SongInfo =
            serde_json::from_str(r#"{"title":"Obijmy (Live)","track":"Обійми","uploader":"OE"}"#)
                .unwrap();
        assert_eq!(info.names(), ("Обійми".to_owned(), "OE".to_owned()));
    }

    #[test]
    fn a_video_that_is_not_a_song_keeps_its_own_name() {
        let info: SongInfo = serde_json::from_str(
            r#"{"title":"Artist - Song (Official Video)","uploader":"SomeVEVO","artist":" "}"#,
        )
        .unwrap();
        assert_eq!(
            info.names(),
            ("Artist - Song (Official Video)".to_owned(), String::new())
        );

        assert_eq!(
            SongInfo::default().names(),
            ("Audio".to_owned(), String::new())
        );
    }

    #[test]
    fn a_song_is_asked_for_by_its_address_with_the_ways_around_a_block() {
        let dir = Path::new("work");
        let mut downloader = Downloader::without_tools(dir.to_owned());

        let plain = downloader.youtube_arguments("uiK5NT9yQBQ", dir);
        let tail = &plain[plain.len() - 2..];
        assert_eq!(
            tail,
            ["--", "https://music.youtube.com/watch?v=uiK5NT9yQBQ"]
        );
        for absent in ["--proxy", "--cookies", "--js-runtimes"] {
            assert!(!plain.iter().any(|argument| argument == absent), "{absent}");
        }

        downloader.settings.music_proxy = Some("socks5://127.0.0.1:1080".to_owned());
        downloader.settings.cookies = Some("cookies.txt".into());
        downloader.deno = Some("libs/deno".into());
        let arguments = downloader.youtube_arguments("uiK5NT9yQBQ", dir);
        let follows = |option: &str| {
            let at = arguments.iter().position(|argument| argument == option);
            at.map(|at| arguments[at + 1].as_str())
        };
        assert_eq!(follows("--proxy"), Some("socks5://127.0.0.1:1080"));
        assert_eq!(follows("--cookies"), Some("cookies.txt"));
        assert_eq!(follows("--js-runtimes"), Some("deno:libs/deno"));
        assert_eq!(arguments[arguments.len() - 2], "--");
    }

    #[test]
    fn a_track_of_soundcloud_is_asked_for_in_full_and_without_the_logins() {
        let dir = Path::new("work");
        let mut downloader = Downloader::without_tools(dir.to_owned());
        downloader.settings.music_proxy = Some("socks5://127.0.0.1:1080".to_owned());
        downloader.settings.cookies = Some("cookies.txt".into());

        let arguments = downloader.soundcloud_arguments("1409666920", dir);

        let format = arguments.iter().position(|argument| argument == "--format");
        let formats = &arguments[format.unwrap() + 1];
        assert!(
            formats
                .split('/')
                .all(|format| format.contains("[format_id!*=preview]")),
            "{formats}"
        );
        for absent in ["--proxy", "--cookies", "--embed-metadata"] {
            assert!(
                !arguments.iter().any(|argument| argument == absent),
                "{absent}"
            );
        }
        assert_eq!(
            arguments[arguments.len() - 2..],
            ["--", "https://api.soundcloud.com/tracks/1409666920"]
        );
    }

    /// What comes of a song on a server that `YouTube` turns away.
    #[cfg(unix)]
    async fn fetched(id: &str, title: &str) -> Result<Track, DownloadError> {
        let dir = tempfile::tempdir().unwrap();
        let song = Song::named(id, &format!("Король и Шут – {title}"), Some(192));
        let downloader = Downloader::turned_away(dir.path().to_owned());
        downloader.song(&song).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_song_that_youtube_gives_is_not_looked_for_elsewhere() {
        let track = fetched("givenbyyout", "Лесник").await.unwrap();

        assert_eq!(track.source, Source::YouTube);
        assert_eq!(track.duration, Some(192));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_song_that_youtube_refuses_comes_from_soundcloud_under_its_own_name() {
        // The label's own upload is encrypted, so it is the next one that comes.
        let track = fetched("aaaaaaaaaaa", "Лесник").await.unwrap();

        assert_eq!(track.source, Source::SoundCloud);
        assert_eq!(track.title, "Лесник");
        assert_eq!(track.artist, "Король и Шут");
        assert_eq!(track.duration, Some(190));
        let name = track.path.file_name().unwrap();
        assert_eq!(name, "Король и Шут - Лесник.m4a");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_song_that_nobody_gives_fails_the_way_youtube_failed() {
        for title in ["Encrypted", "Unknown", "Unreachable"] {
            let outcome = fetched("aaaaaaaaaaa", title).await;
            assert!(matches!(outcome, Err(DownloadError::Refused)), "{title}");
        }
    }

    /// The tools at `YT_DLP` and `FFMPEG`, for the tests that ask the real sites.
    fn real_tools(work_dir: &Path) -> Downloader {
        let tool = |name| std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set"));
        let mut downloader =
            Downloader::without_tools(work_dir.to_owned()).with_ffmpeg(tool("FFMPEG").into());
        downloader.yt_dlp = tool("YT_DLP").into();
        downloader
    }

    #[tokio::test]
    #[ignore = "asks the real SoundCloud, which needs yt-dlp and ffmpeg"]
    async fn a_song_comes_whole_from_the_real_soundcloud() {
        let dir = tempfile::tempdir().unwrap();
        let song = Song::named("aaaaaaaaaaa", "Океан Ельзи – Обійми", Some(225));

        let track = real_tools(dir.path()).soundcloud_song(&song).await;

        let track = track.unwrap().expect("no track was found");
        let bytes = std::fs::metadata(&track.path).unwrap().len();
        assert!(bytes > 1_000_000, "{bytes} bytes");
        assert!(track.cover.is_some());
    }

    #[test]
    fn a_song_file_is_named_after_the_song() {
        assert_eq!(
            song_file_name("The Dead Dance", "Lady Gaga"),
            "Lady Gaga - The Dead Dance.m4a"
        );
        assert_eq!(song_file_name("Обійми", ""), "Обійми.m4a");
        assert_eq!(
            song_file_name("What?  <Live> 1/2: \"A|B\"\n*", "AC/DC"),
            "AC DC - What Live 1 2 A B.m4a"
        );
        assert_eq!(song_file_name("..", ""), "audio.m4a");
        assert_eq!(song_file_name("???", ""), "audio.m4a");

        let long = song_file_name(&"я".repeat(300), "Хтось");
        assert_eq!(long.chars().count(), 80 + ".m4a".len());
    }

    #[test]
    fn songs_listed_by_yt_dlp_are_read() {
        let output = "uiK5NT9yQBQ\tThe Dead Dance\n\
                      gvLosCvGwic\t Dead Dance \n\
                      uiK5NT9yQBQ\tThe Dead Dance\n\
                      not-an-id\tSomething\n\
                      0JSQKNgS_Eo\tNA\n\
                      a line without a tab\n";

        let songs = listed_songs(output);

        let listed: Vec<(&str, &str)> = songs
            .iter()
            .map(|song| (song.id.as_str(), song.title.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("uiK5NT9yQBQ", "The Dead Dance"),
                ("gvLosCvGwic", "Dead Dance")
            ]
        );
        assert!(songs.iter().all(|song| song.artist.is_empty()));
    }

    #[test]
    fn files_are_sorted_into_kinds_by_extension() {
        let kind = |name: &str| FileKind::of(Path::new(name));
        assert_eq!(kind("a.jpg"), Some(FileKind::Photo));
        assert_eq!(kind("a.WEBP"), Some(FileKind::Photo));
        assert_eq!(kind("a.mp4"), Some(FileKind::Video));
        assert_eq!(kind("a.gif"), Some(FileKind::Animation));
        assert_eq!(kind("a.mp3"), None);
        assert_eq!(kind("a.jpg.part"), None);
        assert_eq!(kind("noextension"), None);
    }

    #[test]
    fn third_party_replies_are_parsed() {
        let video = r#"{"code":0,"msg":"success","data":{"play":"https://cdn.example/v.mp4","images":null,"duration":11}}"#;
        let reply: ThirdPartyReply = serde_json::from_str(video).unwrap();
        let post = reply.data.unwrap();
        assert_eq!(reply.code, 0);
        assert_eq!(post.play.as_deref(), Some("https://cdn.example/v.mp4"));
        assert!(post.images.is_none());

        let refused = r#"{"code":-1,"msg":"Url parsing is failed!"}"#;
        let reply: ThirdPartyReply = serde_json::from_str(refused).unwrap();
        assert_eq!(reply.code, -1);
        assert!(reply.data.is_none());
    }

    #[tokio::test]
    async fn the_finished_video_is_picked_over_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        assert!(largest_file(dir.path()).await.unwrap().is_none());

        std::fs::write(dir.path().join("video.mp4"), vec![0; 10]).unwrap();
        std::fs::write(dir.path().join("video.f1.mp4.part"), vec![0; 500]).unwrap();
        std::fs::write(dir.path().join("video.info"), vec![0; 3]).unwrap();

        let (path, bytes) = largest_file(dir.path()).await.unwrap().unwrap();
        assert_eq!(path.file_name().unwrap(), "video.mp4");
        assert_eq!(bytes, 10);
    }

    #[test]
    fn the_machine_decides_how_many_downloads_run_at_once() {
        assert!((1..=MAX_CONCURRENCY).contains(&default_concurrency()));
    }

    #[tokio::test]
    async fn downloads_left_by_a_killed_run_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let leftover = dir.path().join("dl-abc123");
        std::fs::create_dir(&leftover).unwrap();
        std::fs::write(leftover.join("video.mp4.part"), [0; 10]).unwrap();
        std::fs::create_dir(dir.path().join("something-else")).unwrap();

        clear_leftovers(dir.path()).await;

        assert!(!leftover.exists());
        assert!(dir.path().join("something-else").exists());
    }

    #[tokio::test]
    async fn only_sendable_media_is_collected() {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("1.jpg", 5),
            ("2.png", 5),
            ("sound.mp3", 5),
            ("empty.jpg", 0),
            ("3.gif", 5),
        ] {
            std::fs::write(dir.path().join(name), vec![0; bytes]).unwrap();
        }

        let files = media_files(dir.path()).await.unwrap();
        let mut names: Vec<_> = files
            .iter()
            .map(|file| file.path.file_name().unwrap().to_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["1.jpg", "2.png", "3.gif"]);
    }
}
