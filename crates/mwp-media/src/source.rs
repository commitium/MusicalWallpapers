//! Decide whether a URL may be opened to obtain frames.
//!
//! Browser media-source and blob URLs are not readable without capturing the
//! page. DRM storefronts are refused. YouTube page URLs are a separate case:
//! resolving them needs yt-dlp and does not go through the browser.

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameSource {
    None,
    File(String),
    Http(String),
    YouTube(String),
    Unavailable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationKind {
    Video,
    Audio,
    None,
}

const DRM_SUFFIXES: &[&str] = &[
    "netflix.com",
    "disneyplus.com",
    "primevideo.com",
    "hulu.com",
    "hbomax.com",
    "max.com",
    "tv.apple.com",
    "spotify.com",
];

const YOUTUBE_SUFFIXES: &[&str] = &["youtube.com", "youtu.be", "youtube-nocookie.com"];

const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "webm", "mkv", "mov", "ogv", "m4v", "avi", "gif", "m3u8", "mpd", "mpeg", "mpg",
];

/// `page_url` is the document. `current_src` is the media element's URL, which
/// is often `blob:` for a browser player.
pub fn classify_location(page_url: &str, current_src: &str) -> FrameSource {
    if let Some(reason) = drm_reason(page_url).or_else(|| drm_reason(current_src)) {
        return FrameSource::Unavailable(reason);
    }
    if let Some(path) = local_path(current_src) {
        return FrameSource::File(path);
    }
    if is_direct_media(current_src) {
        return FrameSource::Http(current_src.to_string());
    }
    if is_youtube(page_url) || is_youtube(current_src) {
        let page = if page_url.is_empty() {
            current_src
        } else {
            page_url
        };
        return FrameSource::YouTube(page.to_string());
    }
    if current_src.starts_with("blob:") || current_src.starts_with("mediasource:") {
        return FrameSource::Unavailable(
            "browser media buffers are not readable; MusicalWallpapers does not capture the page"
                .into(),
        );
    }
    if current_src.is_empty() && page_url.is_empty() {
        return FrameSource::None;
    }
    FrameSource::Unavailable("no accessible media URL".into())
}

pub fn drm_reason(url: &str) -> Option<String> {
    let host = host_of(url)?;
    if DRM_SUFFIXES
        .iter()
        .any(|suffix| host_matches(&host, suffix))
    {
        Some(format!("DRM service {host} is not supported"))
    } else {
        None
    }
}

fn is_youtube(url: &str) -> bool {
    host_of(url)
        .map(|host| {
            YOUTUBE_SUFFIXES
                .iter()
                .any(|suffix| host_matches(&host, suffix))
        })
        .unwrap_or(false)
}

fn host_matches(host: &str, suffix: &str) -> bool {
    host == suffix || host.ends_with(&format!(".{suffix}"))
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

fn local_path(url: &str) -> Option<String> {
    if let Some(path) = crate::probe::file_url_to_path(url) {
        return Some(path.to_string_lossy().into_owned());
    }
    if url.starts_with('/') && Path::new(url).extension().is_some() {
        return Some(url.to_string());
    }
    None
}

fn is_direct_media(url: &str) -> bool {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return false;
    }
    if host_of(url)
        .map(|h| h == "googlevideo.com" || h.ends_with(".googlevideo.com"))
        .unwrap_or(false)
    {
        return true;
    }
    let no_query = url.split(['?', '#']).next().unwrap_or(url);
    let ext = Path::new(no_query)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    MEDIA_EXTENSIONS.contains(&ext.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_table() {
        let cases = [
            (
                "https://www.youtube.com/watch?v=abc",
                "blob:https://www.youtube.com/1111",
                "youtube",
            ),
            ("https://youtu.be/abc", "", "youtube"),
            (
                "https://www.netflix.com/watch/1",
                "blob:https://www.netflix.com/x",
                "drm",
            ),
            ("https://open.spotify.com/track/1", "", "drm"),
            (
                "https://example.com/a",
                "https://example.com/video.mp4?token=1",
                "http",
            ),
            (
                "https://example.com/a",
                "https://rr3---sn.googlevideo.com/videoplayback?id=1",
                "http",
            ),
            (
                "https://example.com/player",
                "blob:https://example.com/1",
                "blob",
            ),
            ("https://example.com/notes", "", "none-url"),
            ("", "file:///tmp/clip.mkv", "file"),
        ];
        for (page, src, expect) in cases {
            let got = classify_location(page, src);
            let label = match &got {
                FrameSource::YouTube(_) => "youtube",
                FrameSource::Unavailable(reason) if reason.contains("DRM") => "drm",
                FrameSource::Unavailable(reason) if reason.contains("browser media") => "blob",
                FrameSource::Unavailable(_) => "none-url",
                FrameSource::Http(_) => "http",
                FrameSource::File(_) => "file",
                FrameSource::None => "none",
            };
            assert_eq!(label, expect, "{page} {src} -> {got:?}");
        }
    }
}
