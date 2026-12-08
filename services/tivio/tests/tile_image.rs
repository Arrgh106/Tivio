//! The tile pictures (`tivio::tile_image`): drawing (size, logo box,
//! automatic color), the address hash and the public route
//! `/tiles/{folder}-{hash}.png` against a wiremock image server.

mod common;

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use image::{ImageFormat, Rgba, RgbaImage};
use sqlx::PgPool;
use tivio::net::NetPolicy;
use tivio::tile_image::{self, DARK, LIGHT, Shape, Tiles, render_tile, tile_hash, tile_url};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LOGO: &str = "https://image.tmdb.org/t/p/original/logo.svg";

/// A PNG of `w`×`h`: transparent with an opaque `color` rectangle in the
/// middle half (so the visible logo is `w/2`×`h/2`).
fn logo_png(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let mut img = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
    for y in h / 4..h / 4 + h / 2 {
        for x in w / 4..w / 4 + w / 2 {
            img.put_pixel(x, y, Rgba([color[0], color[1], color[2], 255]));
        }
    }
    let mut png = Vec::new();
    img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .unwrap();
    png
}

fn decode(png: &[u8]) -> image::RgbImage {
    image::load_from_memory_with_format(png, ImageFormat::Png)
        .unwrap()
        .to_rgb8()
}

/// The box of all pixels that differ from the corner pixel.
fn logo_box(img: &image::RgbImage) -> (u32, u32, u32, u32) {
    let bg = *img.get_pixel(0, 0);
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if *p != bg {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    (x0, y0, x1, y1)
}

#[test]
fn sizes_and_logo_box() {
    // A wide logo (limited by the width) and a tall one (by the height).
    for (lw, lh) in [(800, 100), (100, 400)] {
        let png = logo_png(lw, lh, [255, 255, 255]);
        for (shape, (w, h), (sw, sh)) in [
            (Shape::Landscape, (1280, 720), (0.70, 0.45)),
            (Shape::Poster, (600, 900), (0.80, 0.30)),
        ] {
            let tile = decode(&render_tile(&png, Some([0, 0, 0]), shape).unwrap());
            assert_eq!(tile.dimensions(), (w, h), "{shape:?}");
            let (x0, y0, x1, y1) = logo_box(&tile);
            let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
            // Lanczos rings by a pixel at most.
            assert!(f64::from(bw) <= f64::from(w) * sw + 2.0, "{shape:?} {bw}");
            assert!(f64::from(bh) <= f64::from(h) * sh + 2.0, "{shape:?} {bh}");
            // One side fills its box.
            assert!(
                f64::from(bw) >= f64::from(w) * sw - 3.0
                    || f64::from(bh) >= f64::from(h) * sh - 3.0,
                "{shape:?} {bw}x{bh}"
            );
            // Centred.
            let (cx, cy) = (x0 + x1, y0 + y1);
            assert!(cx.abs_diff(w - 1) <= 3, "{shape:?} {cx}");
            assert!(cy.abs_diff(h - 1) <= 3, "{shape:?} {cy}");
        }
    }
}

#[test]
fn background_is_the_color_or_automatic() {
    let white = logo_png(400, 100, [250, 250, 250]);
    let black = logo_png(400, 100, [5, 5, 5]);
    let corner = |png: &[u8], color| {
        decode(&render_tile(png, color, Shape::Landscape).unwrap())
            .get_pixel(0, 0)
            .0
    };
    assert_eq!(corner(&white, Some([0xE5, 0x09, 0x14])), [0xE5, 0x09, 0x14]);
    assert_eq!(corner(&white, None), DARK);
    assert_eq!(corner(&black, None), LIGHT);
}

#[test]
fn unreadable_and_huge_logos_are_refused() {
    assert!(render_tile(b"kein Bild", None, Shape::Poster).is_err());
    // Bigger than 4096 pixels: refused before decoding.
    let huge = {
        let img = image::GrayImage::new(5000, 1);
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        png
    };
    assert!(matches!(
        render_tile(&huge, None, Shape::Poster),
        Err(tile_image::TileError::TooLarge)
    ));
}

/// The same logo as a JPEG (opaque: black around a white rectangle).
fn logo_jpeg(w: u32, h: u32) -> Vec<u8> {
    let mut img = image::RgbImage::from_pixel(w, h, image::Rgb([0, 0, 0]));
    for y in h / 4..h / 4 + h / 2 {
        for x in w / 4..w / 4 + w / 2 {
            img.put_pixel(x, y, image::Rgb([255, 255, 255]));
        }
    }
    let mut jpeg = Vec::new();
    img.write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
        .unwrap();
    jpeg
}

#[test]
fn jpeg_logos_are_drawn() {
    let tile = decode(
        &render_tile(
            &logo_jpeg(200, 200),
            Some([0x10, 0x20, 0x30]),
            Shape::Poster,
        )
        .unwrap(),
    );
    assert_eq!(tile.dimensions(), (600, 900));
    assert_eq!(tile.get_pixel(0, 0).0, [0x10, 0x20, 0x30]);
    // The opaque square fills 30 % of the height, centred.
    let (x0, y0, x1, y1) = logo_box(&tile);
    assert!((y1 - y0 + 1).abs_diff(270) <= 2, "{y0}..{y1}");
    assert!((x0 + x1).abs_diff(599) <= 3 && (y0 + y1).abs_diff(899) <= 3);
}

#[test]
fn leftover_temporary_files_are_swept() {
    let dir = std::env::temp_dir().join(format!("tivio-tiles-sweep-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let kept = format!("{}-0123456789ab.png", Uuid::new_v4());
    let temp = format!(".{kept}.{}", Uuid::new_v4());
    std::fs::write(dir.join(&kept), b"x").unwrap();
    std::fs::write(dir.join(&temp), b"x").unwrap();
    let _tiles = Tiles::new(
        "http://127.0.0.1:9/".parse().unwrap(),
        NetPolicy::AllowPrivate,
        dir.clone(),
    );
    assert!(dir.join(&kept).is_file());
    assert!(!dir.join(&temp).exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn hash_changes_with_logo_color_and_shape() {
    let base = tile_hash(LOGO, Some("#E50914"), "LANDSCAPE");
    assert_eq!(base.len(), 12);
    assert_eq!(base, tile_hash(LOGO, Some("#e50914"), "LANDSCAPE"));
    for other in [
        tile_hash(
            "https://image.tmdb.org/t/p/original/other.png",
            Some("#E50914"),
            "LANDSCAPE",
        ),
        tile_hash(LOGO, Some("#000000"), "LANDSCAPE"),
        tile_hash(LOGO, None, "LANDSCAPE"),
        tile_hash(LOGO, Some("#E50914"), "POSTER"),
    ] {
        assert_ne!(base, other);
    }
    let folder = Uuid::new_v4();
    assert_eq!(
        tile_url("https://tivio.example", folder, LOGO, None, "POSTER"),
        format!(
            "https://tivio.example/tiles/{folder}-{}.png",
            tile_hash(LOGO, None, "POSTER")
        )
    );
}

// --- Route ----------------------------------------------------------------------

struct Env {
    pool: PgPool,
    app: Router,
    images: MockServer,
    dir: PathBuf,
    collection: Uuid,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn env(test: &str) -> Option<Env> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let images = MockServer::start().await;
    let dir = std::env::temp_dir().join(format!("tivio-tiles-test-{}", Uuid::new_v4()));
    let mut state = common::state(&url, "http://127.0.0.1:9").await;
    state.tiles = Arc::new(Tiles::new(
        images.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
        dir.clone(),
    ));
    let collection: Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collections (title, enabled) VALUES ($1, false) RETURNING id",
    )
    .bind(format!("Kacheltest {test}"))
    .fetch_one(&pool)
    .await
    .unwrap();
    Some(Env {
        pool,
        app: tivio::app(state, Router::new()),
        images,
        dir,
        collection,
    })
}

impl Env {
    async fn folder(&self, logo: Option<&str>, color: Option<&str>, shape: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO tivio.central_collection_folders
                    (collection_id, title, tile_logo, tile_color, tile_shape)
             VALUES ($1, 'Netflix', $2, $3, $4) RETURNING id",
        )
        .bind(self.collection)
        .bind(logo)
        .bind(color)
        .bind(shape)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn get(&self, uri: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let resp = self
            .app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec();
        (status, headers, body)
    }

    async fn cleanup(&self) {
        sqlx::query("DELETE FROM tivio.central_collections WHERE id = $1")
            .bind(self.collection)
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

fn tile_path(folder: Uuid, logo: &str, color: Option<&str>, shape: &str) -> String {
    format!("/tiles/{folder}-{}.png", tile_hash(logo, color, shape))
}

#[tokio::test]
async fn route_serves_and_keeps_the_picture() {
    let Some(env) = env("route_serves_and_keeps_the_picture").await else {
        return;
    };
    // The .svg logo is loaded as PNG in width 500, once.
    Mock::given(method("GET"))
        .and(path("/t/p/w500/logo.png"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "image/png")
                .set_body_bytes(logo_png(500, 120, [255, 255, 255])),
        )
        .expect(1)
        .mount(&env.images)
        .await;
    let folder = env.folder(Some(LOGO), Some("#E50914"), "LANDSCAPE").await;
    let uri = tile_path(folder, LOGO, Some("#E50914"), "LANDSCAPE");
    let (status, headers, body) = env.get(&uri).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        headers[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    let tile = decode(&body);
    assert_eq!(tile.dimensions(), (1280, 720));
    assert_eq!(tile.get_pixel(0, 0).0, [0xE5, 0x09, 0x14]);
    // The second request comes from the disk (the mock expects one load).
    let (status, _, again) = env.get(&uri).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again, body);
    assert!(env.dir.join(&uri["/tiles/".len()..]).is_file());
    env.cleanup().await;
}

#[tokio::test]
async fn jpeg_logo_is_requested_as_jpeg() {
    let Some(env) = env("jpeg_logo_is_requested_as_jpeg").await else {
        return;
    };
    let logo = "https://image.tmdb.org/t/p/original/pbpMk2JmcoNnQwx5JGpXngfoWtp.jpg";
    Mock::given(method("GET"))
        .and(path("/t/p/w500/pbpMk2JmcoNnQwx5JGpXngfoWtp.jpg"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "image/jpeg")
                .set_body_bytes(logo_jpeg(300, 300)),
        )
        .expect(1)
        .mount(&env.images)
        .await;
    let folder = env.folder(Some(logo), None, "LANDSCAPE").await;
    let (status, headers, body) = env.get(&tile_path(folder, logo, None, "LANDSCAPE")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(decode(&body).dimensions(), (1280, 720));
    env.cleanup().await;
}

#[tokio::test]
async fn route_refuses_unknown_folders_and_hashes() {
    let Some(env) = env("route_refuses_unknown_folders_and_hashes").await else {
        return;
    };
    let folder = env.folder(Some(LOGO), None, "POSTER").await;
    let plain = env.folder(None, None, "POSTER").await;
    for uri in [
        // Unknown folder.
        tile_path(Uuid::new_v4(), LOGO, None, "POSTER"),
        // Hash of another color or shape.
        tile_path(folder, LOGO, Some("#000000"), "POSTER"),
        tile_path(folder, LOGO, None, "LANDSCAPE"),
        // A folder without a logo.
        tile_path(plain, LOGO, None, "POSTER"),
        // Not a picture name.
        format!("/tiles/{folder}.png"),
        "/tiles/x".to_owned(),
    ] {
        let (status, _, _) = env.get(&uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    // Nothing was loaded.
    assert!(env.images.received_requests().await.unwrap().is_empty());
    env.cleanup().await;
}

#[tokio::test]
async fn route_answers_502_without_keeping_on_logo_errors() {
    let Some(env) = env("route_answers_502_without_keeping_on_logo_errors").await else {
        return;
    };
    let broken = "https://image.tmdb.org/t/p/original/broken.png";
    let large = "https://image.tmdb.org/t/p/original/large.png";
    let missing = "https://image.tmdb.org/t/p/original/missing.png";
    Mock::given(method("GET"))
        .and(path("/t/p/w500/broken.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"kein Bild".to_vec()))
        // Once: the failure is remembered for a minute.
        .expect(1)
        .mount(&env.images)
        .await;
    Mock::given(method("GET"))
        .and(path("/t/p/w500/large.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![0u8; 5 * 1024 * 1024 + 1]))
        .mount(&env.images)
        .await;
    Mock::given(method("GET"))
        .and(path("/t/p/w500/missing.png"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&env.images)
        .await;
    for logo in [broken, large, missing] {
        let folder = env.folder(Some(logo), None, "POSTER").await;
        let uri = tile_path(folder, logo, None, "POSTER");
        let (status, headers, _) = env.get(&uri).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{logo}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(!env.dir.join(&uri["/tiles/".len()..]).exists());
        if logo == broken {
            // Nothing kept; within a minute the next request answers 502
            // without asking TMDB again.
            let (status, _, _) = env.get(&uri).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY);
            assert!(!env.dir.join(&uri["/tiles/".len()..]).exists());
        }
    }
    env.cleanup().await;
}

#[tokio::test]
async fn new_picture_replaces_the_folders_older_one() {
    let Some(env) = env("new_picture_replaces_the_folders_older_one").await else {
        return;
    };
    Mock::given(method("GET"))
        .and(path("/t/p/w500/logo.png"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(logo_png(300, 100, [0, 0, 0])))
        .mount(&env.images)
        .await;
    let folder = env.folder(Some(LOGO), None, "POSTER").await;
    let first = tile_path(folder, LOGO, None, "POSTER");
    assert_eq!(env.get(&first).await.0, StatusCode::OK);
    // Automatic color for a dark logo.
    assert_eq!(decode(&env.get(&first).await.2).get_pixel(0, 0).0, LIGHT);
    sqlx::query(
        "UPDATE tivio.central_collection_folders SET tile_shape = 'LANDSCAPE' WHERE id = $1",
    )
    .bind(folder)
    .execute(&env.pool)
    .await
    .unwrap();
    assert_eq!(env.get(&first).await.0, StatusCode::NOT_FOUND);
    let second = tile_path(folder, LOGO, None, "LANDSCAPE");
    assert_eq!(env.get(&second).await.0, StatusCode::OK);
    assert!(!env.dir.join(&first["/tiles/".len()..]).exists());
    assert!(env.dir.join(&second["/tiles/".len()..]).is_file());
    env.cleanup().await;
}
