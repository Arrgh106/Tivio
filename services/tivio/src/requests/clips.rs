//! The short clips a request link plays (built by
//! `scripts/make-request-clips.sh`, compiled in), served with byte ranges
//! as video players expect.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;

use crate::i18n::Lang;

/// What a clip says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clip {
    /// "✓ Requested".
    Requested,
    /// "Not requested yet": the player opened the link by itself.
    ChooseToRequest,
    AlreadyDownloading,
    AlreadyAvailable,
    Failed,
    RateLimited,
    /// Another tap's request is still running.
    Running,
    /// "Not there yet": what a link shows without an action.
    Status,
}

pub const ALL_CLIPS: [Clip; 8] = [
    Clip::Requested,
    Clip::ChooseToRequest,
    Clip::AlreadyDownloading,
    Clip::AlreadyAvailable,
    Clip::Failed,
    Clip::RateLimited,
    Clip::Running,
    Clip::Status,
];

macro_rules! clip_files {
    ($lang:literal) => {
        [
            include_bytes!(concat!("../../assets/clips/", $lang, "/requested.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/choose.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/downloading.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/available.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/error.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/rate-limited.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/running.mp4")).as_slice(),
            include_bytes!(concat!("../../assets/clips/", $lang, "/status.mp4")).as_slice(),
        ]
    };
}

/// In the order of [`ALL_CLIPS`].
static DE: [&[u8]; 8] = clip_files!("de");
static EN: [&[u8]; 8] = clip_files!("en");

/// The MP4 file of `clip` in `lang`.
pub fn bytes(clip: Clip, lang: Lang) -> &'static [u8] {
    let files = match lang {
        Lang::De => &DE,
        Lang::En => &EN,
    };
    files[clip as usize]
}

/// The first byte a `Range` header asks for: `None` without one;
/// `Some(u64::MAX)` for anything other than a single `bytes=N-[M]` (a
/// suffix range, several ranges, another unit, garbage).
pub fn range_start(range: Option<&HeaderValue>) -> Option<u64> {
    let range = range?;
    Some(single_range(range).map_or(u64::MAX, |(start, _)| start))
}

/// `bytes=N-` or `bytes=N-M` as `(N, M)`.
fn single_range(range: &HeaderValue) -> Option<(u64, Option<u64>)> {
    let spec = range.to_str().ok()?.trim().strip_prefix("bytes=")?;
    let (start, end) = spec.split_once('-')?;
    let start = digits(start)?;
    let end = if end.trim().is_empty() {
        None
    } else {
        Some(digits(end)?)
    };
    Some((start, end))
}

/// Non-empty ASCII digits (surrounding blanks allowed) as a number.
fn digits(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// The part of a file of `len` bytes a `Range` header asks for.
enum Part {
    Whole,
    Bytes(usize, usize),
    Unsatisfiable,
}

fn part(range: Option<&HeaderValue>, len: usize) -> Part {
    let Some(spec) = range
        .and_then(|r| r.to_str().ok())
        .and_then(|r| r.trim().strip_prefix("bytes="))
    else {
        return Part::Whole;
    };
    let len64 = len as u64;
    if let Some(suffix) = spec.trim().strip_prefix('-') {
        return match digits(suffix) {
            Some(0) => Part::Unsatisfiable,
            // The last `n` bytes (all of them when `n` is larger).
            Some(n) => Part::Bytes(len - n.min(len64) as usize, len - 1),
            None => Part::Whole,
        };
    }
    match range.and_then(single_range) {
        Some((start, _)) if start >= len64 => Part::Unsatisfiable,
        Some((start, end)) if end.is_none_or(|e| e >= start) => {
            let end = end.map_or(len64 - 1, |e| e.min(len64 - 1));
            // Both are below `len`, which is a `usize`.
            Part::Bytes(start as usize, end as usize)
        }
        // Several ranges or an invalid one: the whole file (RFC 9110 14.2).
        _ => Part::Whole,
    }
}

/// `clip` in `lang` as `200` (whole), `206` (one range) or `416`, with
/// `Content-Type`, `Accept-Ranges` and `Content-Length`; `HEAD` gets the
/// same headers without a body.
pub fn respond(clip: Clip, lang: Lang, head: bool, range: Option<&HeaderValue>) -> Response {
    let file = bytes(clip, lang);
    let len = file.len();
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    let (status, body) = match part(range, len) {
        Part::Whole => (StatusCode::OK, file),
        Part::Bytes(start, end) => {
            headers.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")).expect("digits only"),
            );
            (StatusCode::PARTIAL_CONTENT, &file[start..=end])
        }
        Part::Unsatisfiable => {
            headers.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{len}")).expect("digits only"),
            );
            (StatusCode::RANGE_NOT_SATISFIABLE, &file[..0])
        }
    };
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
    let mut response = Response::new(if head {
        Body::empty()
    } else {
        Body::from(body)
    });
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    fn hv(s: &str) -> HeaderValue {
        HeaderValue::from_str(s).unwrap()
    }

    #[test]
    fn every_clip_exists_small_and_is_mp4() {
        for lang in [Lang::De, Lang::En] {
            for clip in ALL_CLIPS {
                let b = bytes(clip, lang);
                assert!(b.len() > 1_000 && b.len() < 100_000, "{clip:?} {lang:?}");
                assert_eq!(&b[4..8], b"ftyp");
            }
        }
        // Each language and clip its own file.
        let mut all: Vec<&[u8]> = [Lang::De, Lang::En]
            .into_iter()
            .flat_map(|l| ALL_CLIPS.map(|c| bytes(c, l)))
            .collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), 2 * ALL_CLIPS.len());
    }

    async fn answer(range: Option<&str>, head: bool) -> (StatusCode, HeaderMap, Vec<u8>) {
        let range = range.map(hv);
        let response = respond(Clip::Requested, Lang::De, head, range.as_ref());
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, headers, body.to_vec())
    }

    #[tokio::test]
    async fn ranges() {
        let full = bytes(Clip::Requested, Lang::De);
        let len = full.len();
        let common = |h: &HeaderMap, length: usize| {
            assert_eq!(h[header::CONTENT_TYPE], "video/mp4");
            assert_eq!(h[header::ACCEPT_RANGES], "bytes");
            assert_eq!(h[header::CONTENT_LENGTH], length.to_string().as_str());
        };

        let (s, h, b) = answer(None, false).await;
        assert_eq!(s, StatusCode::OK);
        common(&h, len);
        assert!(h.get(header::CONTENT_RANGE).is_none());
        assert_eq!(b, full);

        let (s, h, b) = answer(Some("bytes=0-9"), false).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        common(&h, 10);
        assert_eq!(
            h[header::CONTENT_RANGE],
            format!("bytes 0-9/{len}").as_str()
        );
        assert_eq!(b, &full[..10]);

        let (s, h, b) = answer(Some("bytes=10-"), false).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        common(&h, len - 10);
        assert_eq!(
            h[header::CONTENT_RANGE],
            format!("bytes 10-{}/{len}", len - 1).as_str()
        );
        assert_eq!(b, &full[10..]);

        // An end past the file is cut to it.
        let (s, _, b) = answer(Some("bytes=10-99999999"), false).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        assert_eq!(b, &full[10..]);

        let (s, h, b) = answer(Some("bytes=-5"), false).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        common(&h, 5);
        assert_eq!(
            h[header::CONTENT_RANGE],
            format!("bytes {}-{}/{len}", len - 5, len - 1).as_str()
        );
        assert_eq!(b, &full[len - 5..]);

        let (s, h, b) = answer(Some(&format!("bytes={len}-")), false).await;
        assert_eq!(s, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(h[header::CONTENT_RANGE], format!("bytes */{len}").as_str());
        assert_eq!(h[header::CONTENT_TYPE], "video/mp4");
        assert_eq!(h[header::ACCEPT_RANGES], "bytes");
        assert_eq!(h[header::CONTENT_LENGTH], "0");
        assert!(b.is_empty());

        for ignored in ["bytes=0-1,5-6", "items=0-1", "bytes=9-3", "bytes=x-"] {
            let (s, h, b) = answer(Some(ignored), false).await;
            assert_eq!(s, StatusCode::OK, "{ignored}");
            common(&h, len);
            assert_eq!(b, full, "{ignored}");
        }

        let (s, h, b) = answer(None, true).await;
        assert_eq!(s, StatusCode::OK);
        common(&h, len);
        assert!(b.is_empty());
        let (s, h, b) = answer(Some("bytes=0-9"), true).await;
        assert_eq!(s, StatusCode::PARTIAL_CONTENT);
        common(&h, 10);
        assert!(b.is_empty());
    }

    #[test]
    fn range_start_values() {
        assert_eq!(range_start(None), None);
        assert_eq!(range_start(Some(&hv("bytes=0-"))), Some(0));
        assert_eq!(range_start(Some(&hv("bytes=0-1"))), Some(0));
        assert_eq!(range_start(Some(&hv("bytes=100-"))), Some(100));
        assert_eq!(range_start(Some(&hv("bytes=-500"))), Some(u64::MAX));
        assert_eq!(range_start(Some(&hv("items=0-1"))), Some(u64::MAX)); // unknown: no action
        assert_eq!(range_start(Some(&hv("bytes=0-1,5-6"))), Some(u64::MAX));
        assert_eq!(range_start(Some(&hv("bytes=x-"))), Some(u64::MAX));
    }
}
