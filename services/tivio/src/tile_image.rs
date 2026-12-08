//! Tile pictures Tivio makes itself: a folder with a logo
//! (`tivio.central_collection_folders.tile_logo`, migration 41) gets a
//! picture in its tile's aspect ratio – the logo centred on the tile color –
//! as `coverImageUrl`, so the tile is always filled completely.
//!
//! The address is `{TIVIO_PUBLIC_URL}/tiles/{folder}-{hash}.png`
//! ([`tile_url`]); the hash covers the logo address, the color, the shape
//! and [`RENDER_VERSION`], so every change gives a new address (the apps
//! cache pictures by address). The route ([`routes`]) needs no sign-in (the
//! apps load pictures without headers) and answers only a known folder with
//! a logo and the matching hash, everything else is `404`.
//!
//! The logo is loaded from TMDB's image server (width 500, PNG or JPEG, an
//! SVG as its PNG rendition, see [`logo_png_url`]) within [`FETCH_TIMEOUT`], at most [`MAX_LOGO_BYTES`]
//! and [`MAX_LOGO_SIDE`] pixels per side (checked before decoding). The
//! finished picture is kept on disk (`TIVIO_TILE_CACHE_DIR`); a logo that
//! cannot be loaded or read gives `502`, nothing is kept; the same picture
//! is asked again from TMDB only after [`FAILURE_TTL`].

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits, RgbImage, RgbaImage};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::AppState;
use crate::net::NetPolicy;

/// Changes whenever the drawing changes, so the apps load the new pictures.
pub const RENDER_VERSION: u32 = 1;
/// Hex digits of the hash in the address.
const HASH_LEN: usize = 12;
/// Where the pictures are served.
pub const TILES_PATH: &str = "/tiles";
/// The only host a logo may come from.
pub const IMAGE_HOST: &str = "image.tmdb.org";
/// Where logos are loaded from in production.
pub const IMAGE_BASE: &str = "https://image.tmdb.org/";
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_LOGO_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_LOGO_SIDE: u32 = 4096;
/// Background behind a light logo when the folder has no color.
pub const DARK: [u8; 3] = [0x14, 0x14, 0x14];
/// Background behind a dark logo when the folder has no color.
pub const LIGHT: [u8; 3] = [0xF2, 0xF2, 0xF2];
/// `Cache-Control` of a picture: its address changes with its content.
pub const CACHE_CONTROL: &str = "public, max-age=31536000, immutable";
/// How long a picture whose logo failed answers `502` without asking TMDB.
pub const FAILURE_TTL: Duration = Duration::from_secs(60);
/// Failed pictures remembered at most.
const MAX_FAILURES: usize = 1024;
/// How long a logo loaded for a preview is kept in memory.
pub const PREVIEW_LOGO_TTL: Duration = Duration::from_secs(600);
/// Logos kept for previews at most.
const MAX_PREVIEW_LOGOS: usize = 16;

/// The tile's shape (`tile_shape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Landscape,
    Poster,
}

impl Shape {
    /// `LANDSCAPE` is [`Shape::Landscape`], anything else (`POSTER`) a poster.
    pub fn from_name(name: &str) -> Shape {
        if name == "LANDSCAPE" {
            Shape::Landscape
        } else {
            Shape::Poster
        }
    }

    /// Width and height of the picture.
    pub fn size(self) -> (u32, u32) {
        match self {
            Shape::Landscape => (1280, 720),
            Shape::Poster => (600, 900),
        }
    }

    /// The largest share of width and height the logo may cover.
    pub fn logo_box(self) -> (f64, f64) {
        match self {
            Shape::Landscape => (0.70, 0.45),
            Shape::Poster => (0.80, 0.30),
        }
    }
}

/// Removes the temporary files `.{file}.{uuid}` an interrupted write left
/// in `dir` (errors are ignored: the directory may not exist yet).
fn sweep_temporary(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') && name.contains(".png.") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TileError {
    #[error("Logo-Adresse nicht erlaubt")]
    BadAddress,
    #[error("Logo nicht erreichbar")]
    Unreachable,
    #[error("Logo zu groß")]
    TooLarge,
    #[error("Logo nicht lesbar")]
    Unreadable,
    #[error("Kachelbild nicht schreibbar")]
    Encode,
    #[error("Logo kürzlich nicht ladbar")]
    RecentlyFailed,
}

/// `#RRGGBB` as bytes; anything else `None`.
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut rgb = [0u8; 3];
    hex::decode_to_slice(hex, &mut rgb).ok()?;
    Some(rgb)
}

/// The hash in the picture's address (see the module documentation).
pub fn tile_hash(logo: &str, color: Option<&str>, shape: &str) -> String {
    let color = color.map(str::to_ascii_uppercase).unwrap_or_default();
    let shape = match Shape::from_name(shape) {
        Shape::Landscape => "LANDSCAPE",
        Shape::Poster => "POSTER",
    };
    let digest = Sha256::digest(format!("{RENDER_VERSION}\n{logo}\n{color}\n{shape}"));
    let mut hash = hex::encode(digest);
    hash.truncate(HASH_LEN);
    hash
}

/// The file name of the picture: `{folder}-{hash}.png`.
pub fn tile_file(folder: Uuid, logo: &str, color: Option<&str>, shape: &str) -> String {
    format!("{folder}-{}.png", tile_hash(logo, color, shape))
}

/// The address the apps get as `coverImageUrl` (`public_url` without a
/// trailing `/`).
pub fn tile_url(
    public_url: &str,
    folder: Uuid,
    logo: &str,
    color: Option<&str>,
    shape: &str,
) -> String {
    format!(
        "{}{TILES_PATH}/{}",
        public_url.trim_end_matches('/'),
        tile_file(folder, logo, color, shape)
    )
}

/// `{folder}-{hash}.png` split up; `None` for any other name.
fn parse_file(name: &str) -> Option<(Uuid, &str)> {
    let stem = name.strip_suffix(".png")?;
    let (folder, hash) = stem.split_at_checked(36)?;
    let hash = hash.strip_prefix('-')?;
    let folder = Uuid::try_parse(folder).ok()?;
    (hash.len() == HASH_LEN && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then_some((folder, hash))
}

/// Whether `url` is a logo address a folder may keep: `https` on
/// [`IMAGE_HOST`], a path `/t/p/<size>/<file>` with a plain file name.
pub fn is_logo_url(url: &str) -> bool {
    logo_file(url).is_some()
}

/// The file name of a logo address (see [`is_logo_url`]).
fn logo_file(url: &str) -> Option<&str> {
    if url.len() > 2000 {
        return None;
    }
    let rest = url.strip_prefix("https://image.tmdb.org/t/p/")?;
    let (size, file) = rest.split_once('/')?;
    let size_ok = !size.is_empty() && size.bytes().all(|b| b.is_ascii_alphanumeric());
    (size_ok && crate::tmdb_discover::is_logo_path(&format!("/{file}"))).then_some(file)
}

/// Where the logo is loaded from: the same file in width 500 under `base`;
/// `.png`, `.jpg` and `.jpeg` as they are, an `.svg` as its PNG rendition
/// (`.png`). Other files: `None`.
pub fn logo_png_url(base: &Url, logo: &str) -> Option<Url> {
    let file = logo_file(logo)?;
    let (stem, ext) = file.rsplit_once('.')?;
    let ext = match ext.to_ascii_lowercase().as_str() {
        "svg" => "png".to_owned(),
        ext @ ("png" | "jpg" | "jpeg") => ext.to_owned(),
        _ => return None,
    };
    base.join(&format!("t/p/w500/{stem}.{ext}")).ok()
}

/// The average lightness of the logo's opaque pixels decides: light logo →
/// [`DARK`], dark logo → [`LIGHT`]. Without opaque pixels: [`DARK`].
pub fn auto_color(logo: &RgbaImage) -> [u8; 3] {
    let (mut sum, mut count) = (0u64, 0u64);
    for p in logo.pixels().filter(|p| p[3] >= 128) {
        let [r, g, b, _] = p.0;
        // Rec. 601 luma, times 1000.
        sum += 299 * u64::from(r) + 587 * u64::from(g) + 114 * u64::from(b);
        count += 1;
    }
    if count == 0 || sum / count >= 128 * 1000 {
        DARK
    } else {
        LIGHT
    }
}

/// Reads a PNG or JPEG (by its content), refusing more than
/// [`MAX_LOGO_SIDE`] pixels per side before decoding.
fn decode_logo(bytes: &[u8]) -> Result<RgbaImage, TileError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| TileError::Unreadable)?;
    if !matches!(reader.format(), Some(ImageFormat::Png | ImageFormat::Jpeg)) {
        return Err(TileError::Unreadable);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_LOGO_SIDE);
    limits.max_image_height = Some(MAX_LOGO_SIDE);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    match reader.decode() {
        Ok(image) => Ok(image.to_rgba8()),
        Err(image::ImageError::Limits(_)) => Err(TileError::TooLarge),
        Err(_) => Err(TileError::Unreadable),
    }
}

/// The logo without its transparent margin (`None` when nothing is
/// visible).
fn trimmed(logo: &RgbaImage) -> Option<RgbaImage> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in logo.enumerate_pixels() {
        if p[3] > 0 {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    (x0 <= x1).then(|| image::imageops::crop_imm(logo, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image())
}

/// Draws the tile: `logo_png` (a PNG or JPEG) centred on `color` (else
/// [`auto_color`]), scaled to the largest size inside the shape's
/// [`Shape::logo_box`] (Lanczos3). Answers the PNG.
pub fn render_tile(
    logo_png: &[u8],
    color: Option<[u8; 3]>,
    shape: Shape,
) -> Result<Vec<u8>, TileError> {
    let logo = decode_logo(logo_png)?;
    let background = color.unwrap_or_else(|| auto_color(&logo));
    let (width, height) = shape.size();
    let mut tile = RgbImage::from_pixel(width, height, image::Rgb(background));
    if let Some(logo) = trimmed(&logo) {
        let (share_w, share_h) = shape.logo_box();
        let (box_w, box_h) = (f64::from(width) * share_w, f64::from(height) * share_h);
        let scale = (box_w / f64::from(logo.width())).min(box_h / f64::from(logo.height()));
        // Rounded down, so the logo never leaves its box.
        let w = ((f64::from(logo.width()) * scale).floor() as u32).clamp(1, width);
        let h = ((f64::from(logo.height()) * scale).floor() as u32).clamp(1, height);
        // Premultiplied, so transparent pixels leave no dark seam.
        let mut premultiplied = logo;
        for p in premultiplied.pixels_mut() {
            let a = u16::from(p[3]);
            for c in 0..3 {
                p[c] = ((u16::from(p[c]) * a + 127) / 255) as u8;
            }
        }
        let scaled = image::imageops::resize(&premultiplied, w, h, FilterType::Lanczos3);
        let (left, top) = ((width - w) / 2, (height - h) / 2);
        for (x, y, p) in scaled.enumerate_pixels() {
            let a = u16::from(p[3]);
            let dst = tile.get_pixel_mut(left + x, top + y);
            for c in 0..3 {
                let under = u16::from(dst[c]) * (255 - a) / 255;
                dst[c] = (u16::from(p[c]) + under).min(255) as u8;
            }
        }
    }
    let mut png = Vec::new();
    tile.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|_| TileError::Encode)?;
    Ok(png)
}

/// A logo loaded for a preview, and when.
type PreviewLogo = (Instant, Arc<Vec<u8>>);

/// Loading logos and keeping the pictures.
pub struct Tiles {
    client: reqwest::Client,
    /// Where logos are loaded from ([`IMAGE_BASE`]; a mock in tests).
    image_base: Url,
    /// Where the pictures are kept.
    cache_dir: PathBuf,
    /// One picture is drawn at a time (drawing is CPU work).
    drawing: tokio::sync::Semaphore,
    /// Pictures whose logo failed, and when (see [`FAILURE_TTL`]).
    failures: std::sync::Mutex<HashMap<String, Instant>>,
    /// Logos loaded for Root's previews ([`Tiles::preview`]), and when.
    preview_logos: std::sync::Mutex<HashMap<String, PreviewLogo>>,
}

impl std::fmt::Debug for Tiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tiles")
            .field("image_base", &self.image_base.as_str())
            .field("cache_dir", &self.cache_dir)
            .finish_non_exhaustive()
    }
}

impl Tiles {
    /// Logos from TMDB, pictures in `cache_dir`.
    pub fn standard(cache_dir: PathBuf) -> Tiles {
        Tiles::new(
            IMAGE_BASE.parse().expect("static TMDB image URL"),
            NetPolicy::Public,
            cache_dir,
        )
    }

    /// Logos from `image_base` (tests: a mock with `AllowPrivate`).
    /// Leftover temporary files of an interrupted write in `cache_dir` are
    /// removed.
    pub fn new(image_base: Url, policy: NetPolicy, cache_dir: PathBuf) -> Tiles {
        sweep_temporary(&cache_dir);
        Tiles {
            client: crate::net::client(policy, FETCH_TIMEOUT),
            image_base,
            cache_dir,
            drawing: tokio::sync::Semaphore::new(1),
            failures: std::sync::Mutex::default(),
            preview_logos: std::sync::Mutex::default(),
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// The picture for `logo`, `color` and `shape` drawn now, for Root's
    /// preview of unsaved changes: nothing is kept on disk; the logo is
    /// kept in memory for [`PREVIEW_LOGO_TTL`] (a few at most), a failed
    /// one for [`FAILURE_TTL`].
    pub async fn preview(
        &self,
        logo: &str,
        color: Option<[u8; 3]>,
        shape: Shape,
    ) -> Result<Vec<u8>, TileError> {
        if !is_logo_url(logo) {
            return Err(TileError::BadAddress);
        }
        let now = Instant::now();
        let failure_key = format!("preview:{logo}");
        let cached = {
            let mut logos = self
                .preview_logos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            logos.retain(|_, (at, _)| now.saturating_duration_since(*at) < PREVIEW_LOGO_TTL);
            logos.get(logo).map(|(_, bytes)| bytes.clone())
        };
        let bytes = match cached {
            Some(bytes) => bytes,
            None => {
                if self.failed_recently(&failure_key, now) {
                    return Err(TileError::RecentlyFailed);
                }
                let bytes = match self.fetch_logo(logo).await {
                    Ok(bytes) => Arc::new(bytes),
                    Err(e) => {
                        self.remember_failure(&failure_key, Instant::now());
                        return Err(e);
                    }
                };
                let mut logos = self
                    .preview_logos
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if logos.len() >= MAX_PREVIEW_LOGOS {
                    logos.clear();
                }
                logos.insert(logo.to_owned(), (Instant::now(), bytes.clone()));
                bytes
            }
        };
        let _drawing = self
            .drawing
            .acquire()
            .await
            .map_err(|_| TileError::Encode)?;
        tokio::task::spawn_blocking(move || render_tile(&bytes, color, shape))
            .await
            .map_err(|_| TileError::Encode)?
    }

    /// Loads the logo as PNG (see the module documentation).
    pub async fn fetch_logo(&self, logo: &str) -> Result<Vec<u8>, TileError> {
        let url = logo_png_url(&self.image_base, logo).ok_or(TileError::BadAddress)?;
        let resp = self
            .client
            .get(url)
            .timeout(FETCH_TIMEOUT)
            .send()
            .await
            .map_err(|_| TileError::Unreachable)?;
        if !resp.status().is_success() {
            return Err(TileError::Unreachable);
        }
        if resp
            .content_length()
            .is_some_and(|n| n > MAX_LOGO_BYTES as u64)
        {
            return Err(TileError::TooLarge);
        }
        let mut resp = resp;
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| TileError::Unreachable)? {
            if body.len() + chunk.len() > MAX_LOGO_BYTES {
                return Err(TileError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    /// The picture `file` from the disk, else drawn (and kept). The other
    /// pictures of the same folder are removed when a new one is kept.
    async fn picture(
        &self,
        file: &str,
        folder: Uuid,
        logo: &str,
        color: Option<[u8; 3]>,
        shape: Shape,
    ) -> Result<Vec<u8>, TileError> {
        let path = self.cache_dir.join(file);
        if let Ok(png) = tokio::fs::read(&path).await {
            return Ok(png);
        }
        let _flight = crate::flight::single_flight(format!("tile:{file}")).await;
        if let Ok(png) = tokio::fs::read(&path).await {
            return Ok(png);
        }
        if self.failed_recently(file, Instant::now()) {
            return Err(TileError::RecentlyFailed);
        }
        let logo_png = match self.fetch_logo(logo).await {
            Ok(bytes) => bytes,
            Err(e) => {
                self.remember_failure(file, Instant::now());
                return Err(e);
            }
        };
        let _drawing = self
            .drawing
            .acquire()
            .await
            .map_err(|_| TileError::Encode)?;
        let drawn = tokio::task::spawn_blocking(move || render_tile(&logo_png, color, shape))
            .await
            .map_err(|_| TileError::Encode)
            .and_then(|r| r);
        let png = match drawn {
            Ok(png) => png,
            Err(e) => {
                self.remember_failure(file, Instant::now());
                return Err(e);
            }
        };
        if let Err(e) = self.keep(file, folder, &png).await {
            tracing::warn!(error = %e, "Kachelbild nicht zwischengespeichert");
        }
        Ok(png)
    }

    /// Whether the picture `file` failed less than [`FAILURE_TTL`] ago.
    pub fn failed_recently(&self, file: &str, now: Instant) -> bool {
        let failures = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        failures
            .get(file)
            .is_some_and(|at| now.saturating_duration_since(*at) < FAILURE_TTL)
    }

    fn remember_failure(&self, file: &str, now: Instant) {
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if failures.len() >= MAX_FAILURES {
            failures.retain(|_, at| now.saturating_duration_since(*at) < FAILURE_TTL);
            if failures.len() >= MAX_FAILURES {
                failures.clear();
            }
        }
        failures.insert(file.to_owned(), now);
    }

    /// Writes the picture (through a temporary file) and removes the
    /// folder's older ones.
    async fn keep(&self, file: &str, folder: Uuid, png: &[u8]) -> std::io::Result<()> {
        tokio::fs::create_dir_all(&self.cache_dir).await?;
        let prefix = format!("{folder}-");
        let mut entries = tokio::fs::read_dir(&self.cache_dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) && name != file {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
        let temp = self.cache_dir.join(format!(".{file}.{}", Uuid::new_v4()));
        tokio::fs::write(&temp, png).await?;
        if let Err(e) = tokio::fs::rename(&temp, self.cache_dir.join(file)).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(e);
        }
        Ok(())
    }
}

/// `GET /tiles/{folder}-{hash}.png`, without sign-in.
pub fn routes() -> Router<AppState> {
    Router::new().route("/tiles/{file}", get(tile))
}

/// A folder's `tile_logo`, `tile_color` and `tile_shape`.
type TileRow = (Option<String>, Option<String>, String);

async fn tile(State(state): State<AppState>, UrlPath(file): UrlPath<String>) -> Response {
    let not_found = || StatusCode::NOT_FOUND.into_response();
    let Some((folder, hash)) = parse_file(&file) else {
        return not_found();
    };
    let row: Result<Option<TileRow>, sqlx::Error> = sqlx::query_as(
        "SELECT tile_logo, tile_color, tile_shape
               FROM tivio.central_collection_folders WHERE id = $1",
    )
    .bind(folder)
    .fetch_optional(&state.db)
    .await;
    let (logo, color, shape) = match row {
        Ok(Some((Some(logo), color, shape))) => (logo, color, shape),
        Ok(_) => return not_found(),
        Err(_) => {
            tracing::warn!(error = "database", "Kachelbild: Ordner nicht lesbar");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
    };
    if tile_hash(&logo, color.as_deref(), &shape) != hash {
        return not_found();
    }
    let rgb = color.as_deref().and_then(parse_color);
    match state
        .tiles
        .picture(&file, folder, &logo, rgb, Shape::from_name(&shape))
        .await
    {
        Ok(png) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, CACHE_CONTROL),
            ],
            png,
        )
            .into_response(),
        Err(e) => {
            tracing::warn!(error = %e, %folder, "Kachelbild nicht erzeugt");
            (
                StatusCode::BAD_GATEWAY,
                [(header::CACHE_CONTROL, "no-store")],
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_parse() {
        let folder = Uuid::new_v4();
        let file = tile_file(
            folder,
            "https://image.tmdb.org/t/p/original/a.png",
            None,
            "POSTER",
        );
        assert_eq!(parse_file(&file).map(|(f, _)| f), Some(folder));
        for bad in [
            "x.png",
            &format!("{folder}-abc.png"),
            &format!("{folder}-ABCDEF123456.png"),
            &format!("{folder}-abcdef123456.jpg"),
            &format!("{folder}abcdef123456.png"),
        ] {
            assert!(parse_file(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn logo_urls() {
        let base: Url = "https://image.tmdb.org/".parse().unwrap();
        for (logo, want) in [
            (
                "https://image.tmdb.org/t/p/original/abc.png",
                "https://image.tmdb.org/t/p/w500/abc.png",
            ),
            (
                "https://image.tmdb.org/t/p/original/abc.svg",
                "https://image.tmdb.org/t/p/w500/abc.png",
            ),
            (
                "https://image.tmdb.org/t/p/w92/abc.jpg",
                "https://image.tmdb.org/t/p/w500/abc.jpg",
            ),
            (
                "https://image.tmdb.org/t/p/original/abc.jpeg",
                "https://image.tmdb.org/t/p/w500/abc.jpeg",
            ),
        ] {
            assert_eq!(logo_png_url(&base, logo).unwrap().as_str(), want, "{logo}");
        }
        for bad in [
            "http://image.tmdb.org/t/p/original/abc.png",
            "https://image.tmdb.org.evil/t/p/original/abc.png",
            "https://image.tmdb.org/t/p/original/../abc.png",
            "https://image.tmdb.org/t/p/original/a/b.png",
            "https://image.tmdb.org/abc.png",
            "https://example.org/t/p/original/abc.png",
        ] {
            assert!(!is_logo_url(bad), "{bad}");
        }
        assert!(logo_png_url(&base, "https://image.tmdb.org/t/p/original/abc.gif").is_none());
    }

    #[test]
    fn colors_parse() {
        assert_eq!(parse_color("#E50914"), Some([0xE5, 0x09, 0x14]));
        assert_eq!(parse_color("#e50914"), Some([0xE5, 0x09, 0x14]));
        for bad in ["E50914", "#E5091", "#GGGGGG", ""] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
    }
}
