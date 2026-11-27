//! Stream providers: look up a requested movie/episode on a media server
//! and return direct-play stream candidates.

pub mod jellyfin;

use async_trait::async_trait;

/// What the add-on was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaRef {
    Movie {
        imdb: Option<String>,
        tmdb: Option<u64>,
    },
    Episode {
        imdb: Option<String>,
        tmdb: Option<u64>,
        season: u32,
        episode: u32,
    },
}

/// One playable version of an item on a media server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCandidate {
    pub url: String,
    pub height: Option<u32>,
    /// `"HDR"` or `"DV"`.
    pub hdr: Option<&'static str>,
    /// Lower-case ISO 639-1 codes where known.
    pub languages: Vec<String>,
    pub size_bytes: Option<u64>,
    pub filename: Option<String>,
}

#[async_trait]
pub trait StreamProvider: Send + Sync {
    async fn streams(&self, m: &MediaRef) -> anyhow::Result<Vec<StreamCandidate>>;
}

/// `"<Quelle> · <2160p|1080p|720p|SD> <HDR|DV> · <DE, EN>"`; empty parts are omitted.
pub fn label(source_name: &str, c: &StreamCandidate) -> String {
    let mut out = source_name.to_string();
    let mut quality = Vec::new();
    if let Some(h) = c.height {
        quality.push(match h {
            1700.. => "2160p",
            1000.. => "1080p",
            700.. => "720p",
            _ => "SD",
        });
    }
    if let Some(h) = c.hdr {
        quality.push(h);
    }
    if !quality.is_empty() {
        out.push_str(" · ");
        out.push_str(&quality.join(" "));
    }
    if !c.languages.is_empty() {
        out.push_str(" · ");
        let langs: Vec<String> = c.languages.iter().map(|l| l.to_uppercase()).collect();
        out.push_str(&langs.join(", "));
    }
    out
}
