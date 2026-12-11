//! Finds links to `TikTok`, Instagram and Pinterest posts in message text.
//!
//! Only links that pass this filter are ever handed to the downloader, so it is
//! also what keeps the bot from fetching arbitrary addresses on request.

use url::Url;

/// What every supported link has in it somewhere.
const SITES: [&str; 4] = ["tiktok.com", "instagram.com", "pinterest.", "pin.it"];
/// A message can carry many links; more than this is not worth the traffic.
const MAX_LINKS: usize = 3;

/// The supported links in `text`, in order, without repeats.
pub fn find(text: &str) -> Vec<Url> {
    let mut links: Vec<Url> = Vec::new();

    for word in text.split_whitespace() {
        // A cheap test first: almost no word in a chat is a link.
        if !SITES.iter().any(|site| word.contains(site)) {
            continue;
        }
        if let Some(link) = parse(word).filter(is_supported)
            && !links.contains(&link)
        {
            links.push(link);
            if links.len() == MAX_LINKS {
                break;
            }
        }
    }
    links
}

/// Parses a word as an `http(s)` address, accepting it without the scheme too.
fn parse(word: &str) -> Option<Url> {
    let word = word.trim_matches(|c: char| "()[]<>\"'«».,;!".contains(c));
    let url = if word.contains("://") {
        Url::parse(word)
    } else {
        Url::parse(&format!("https://{word}"))
    }
    .ok()?;

    let plain = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none();
    plain.then_some(url)
}

fn is_supported(url: &Url) -> bool {
    let host = host_of(url);
    let segments: Vec<&str> = url
        .path_segments()
        .map_or_default(|segments| segments.filter(|segment| !segment.is_empty()).collect());

    match host {
        // Short share links: the path is an opaque code.
        "vm.tiktok.com" | "vt.tiktok.com" | "pin.it" => !segments.is_empty(),
        "tiktok.com" | "m.tiktok.com" => match segments.as_slice() {
            ["t", _code] => true,
            segments => follows(segments, &["video", "photo", "v"]),
        },
        "instagram.com" => match segments.as_slice() {
            ["share", _, ..] => true,
            segments => follows(segments, &["reel", "reels", "p", "tv"]),
        },
        host if is_pinterest_host(host) => follows(segments.as_slice(), &["pin"]),
        _ => false,
    }
}

/// Whether the link is to `TikTok`.
pub fn is_tiktok(url: &Url) -> bool {
    let host = host_of(url);
    host == "tiktok.com" || host.ends_with(".tiktok.com")
}

/// Whether the link is certainly to photos: a `TikTok` photo post.
pub fn is_photo_post(url: &Url) -> bool {
    is_tiktok(url) && url.path().contains("/photo/")
}

/// Whether the link most likely shows photos rather than a video.
pub fn is_photo(url: &Url) -> bool {
    let host = host_of(url);
    host == "pin.it" || is_pinterest_host(host) || url.path().contains("/photo/")
}

/// The host without the `www.` prefix.
fn host_of(url: &Url) -> &str {
    let host = url.host_str().unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(host)
}

/// Pinterest lives on many domains: `pinterest.com`, `pinterest.co.uk`,
/// and country sites such as `ua.pinterest.com`.
fn is_pinterest_host(host: &str) -> bool {
    const SUFFIXES: [&str; 24] = [
        "com", "co.uk", "de", "fr", "es", "it", "ca", "com.au", "jp", "pt", "at", "ch", "nz", "ie",
        "se", "dk", "nl", "ph", "co.kr", "com.mx", "cl", "kr", "mx", "in",
    ];

    let site = match host.split_once('.') {
        Some((country, site)) if country.len() == 2 && site.starts_with("pinterest.") => site,
        _ => host,
    };
    site.strip_prefix("pinterest.")
        .is_some_and(|suffix| SUFFIXES.contains(&suffix))
}

/// True when one of `markers` appears in the path and something comes after it:
/// `/reel/<id>` is a video, a bare `/reels/` is just the feed.
fn follows(segments: &[&str], markers: &[&str]) -> bool {
    segments
        .windows(2)
        .any(|pair| markers.contains(&pair[0]) && !pair[1].is_empty())
}

#[cfg(test)]
mod tests {
    use super::{find, is_photo, is_photo_post, is_tiktok};

    fn found(text: &str) -> Vec<String> {
        find(text).into_iter().map(String::from).collect()
    }

    #[test]
    fn tiktok_links_are_found() {
        for link in [
            "https://www.tiktok.com/@user/video/7047596209028074758",
            "https://vm.tiktok.com/ZMabcdef/",
            "https://vt.tiktok.com/ZSabcdef/",
            "https://www.tiktok.com/t/ZTabcdef/",
            "https://m.tiktok.com/v/7047596209028074758.html",
        ] {
            assert_eq!(found(link), [link], "{link}");
        }
    }

    #[test]
    fn instagram_links_are_found() {
        for link in [
            "https://www.instagram.com/reel/Chunk8-jurw/",
            "https://www.instagram.com/reels/Cop84x6u7CP/",
            "https://instagram.com/p/aye83DjauH/?igsh=abc",
            "https://www.instagram.com/tv/BkfuX9UB-eK/",
            "https://www.instagram.com/someone/reel/CWqAgUZgCku/",
            "https://www.instagram.com/share/reel/BAbcdef",
        ] {
            assert_eq!(found(link), [link], "{link}");
        }
    }

    #[test]
    fn tiktok_photo_posts_are_found() {
        let link = "https://www.tiktok.com/@user/photo/7240568259186019630";
        assert_eq!(found(link), [link]);
        assert!(is_photo(&find(link)[0]));
        assert!(is_photo_post(&find(link)[0]));
        assert!(is_tiktok(&find(link)[0]));
        assert!(!is_photo_post(&find("https://www.pinterest.com/pin/1/")[0]));
        assert!(!is_photo(&find("https://vm.tiktok.com/ZMabcdef/")[0]));
        assert!(!is_tiktok(&find("https://www.instagram.com/reel/abc/")[0]));
    }

    #[test]
    fn pinterest_links_are_found() {
        for link in [
            "https://www.pinterest.com/pin/858146903966145189/",
            "https://ua.pinterest.com/pin/858146903966145189/",
            "https://www.pinterest.co.uk/pin/858146903966145189/",
            "https://www.pinterest.com/pin/some-title--858146903966145189/",
            "https://pin.it/4abcDEF12",
        ] {
            assert_eq!(found(link), [link], "{link}");
            assert!(is_photo(&find(link)[0]), "{link}");
        }
    }

    #[test]
    fn a_link_is_picked_out_of_a_sentence() {
        assert_eq!(
            found("глянь (https://vm.tiktok.com/ZMabcdef/), це топ"),
            ["https://vm.tiktok.com/ZMabcdef/"]
        );
        assert_eq!(
            found("vm.tiktok.com/ZMabcdef"),
            ["https://vm.tiktok.com/ZMabcdef"]
        );
    }

    #[test]
    fn pages_that_are_not_a_video_are_ignored() {
        for text in [
            "https://www.tiktok.com/@user",
            "https://www.tiktok.com/",
            "https://www.instagram.com/someone/",
            "https://www.instagram.com/reels/",
            "https://www.instagram.com/explore/tags/cats",
            "tiktok.com instagram.com",
            "https://www.pinterest.com/someone/board/",
            "https://www.pinterest.com/pin/",
            "https://pin.it/",
        ] {
            assert_eq!(found(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn lookalike_and_tricky_addresses_are_ignored() {
        for text in [
            "https://evil.com/vm.tiktok.com/ZMabcdef/",
            "https://vm.tiktok.com.evil.com/ZMabcdef/",
            "https://nottiktok.com/@user/video/1",
            "https://vm.tiktok.com@evil.com/ZMabcdef/",
            "https://user:pass@www.instagram.com/reel/abc/",
            "https://www.instagram.com:8080/reel/abc/",
            "ftp://vm.tiktok.com/ZMabcdef/",
            "https://pinterest.evil.com/pin/1/",
            "https://evil.pinterest.com.evil.io/pin/1/",
            "https://notpin.it/abc",
            "--exec=vm.tiktok.com/x",
        ] {
            assert_eq!(found(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn repeats_are_dropped_and_the_count_is_capped() {
        let text =
            "vm.tiktok.com/a vm.tiktok.com/a vm.tiktok.com/b vm.tiktok.com/c vm.tiktok.com/d";
        assert_eq!(
            found(text),
            [
                "https://vm.tiktok.com/a",
                "https://vm.tiktok.com/b",
                "https://vm.tiktok.com/c"
            ]
        );
    }
}
