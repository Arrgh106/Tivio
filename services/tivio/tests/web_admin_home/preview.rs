//! A static preview of the page for review: with `TIVIO_PREVIEW_DIR` set,
//! writes the three tabs (with example rows, a collection and titles
//! without rating) as HTML files plus the assets into that folder. Without
//! it the test does nothing.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use tivio::title_facts::{self, Unrated};
use tivio::tmdb_discover::Kind;
use uuid::Uuid;

use crate::rows::{send, setup};

const ROWS: &str = "/manage/verwaltung/startseite";
const COLLECTIONS: &str = "/manage/verwaltung/startseite/sammlungen";
const RATINGS: &str = "/manage/verwaltung/startseite/ohne-freigabe";

/// The page with the static prefix pointing at `assets/`.
fn local(html: &str) -> String {
    let prefix = tivio::web::STATIC_PREFIX;
    html.replace(&format!("{prefix}/"), "assets/")
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A form to `path` that must succeed.
async fn post(ctx: &crate::rows::Ctx, path: &str, fields: &[(&str, &str)]) {
    let (status, body, _) = send(&ctx.app, ctx.root.post_to(path, fields, true)).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
}

#[tokio::test]
async fn write_static_preview() {
    let Some(dir) = std::env::var_os("TIVIO_PREVIEW_DIR").map(PathBuf::from) else {
        return;
    };
    let Some(ctx) = setup("kt_static_preview").await else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("assets"),
        &dir.join("assets"),
    );
    // A builtin row with filters, a list row.
    post(
        &ctx,
        ROWS,
        &[
            ("row", "movie-popular"),
            ("name:movie-popular", "Beliebte Filme"),
            ("on:movie-popular", "1"),
            ("ff:movie-popular", "1"),
            ("frel:movie-popular", "released"),
            ("ffsk:movie-popular", "12"),
            ("fmr:movie-popular", "6,5"),
        ],
    )
    .await;
    post(
        &ctx,
        ROWS,
        &[
            ("aktion", "hinzufuegen"),
            ("template", "list"),
            ("url", "https://www.themoviedb.org/list/4242-oscars"),
            ("kind", "movie"),
            ("name", "Oscar-Gewinner"),
        ],
    )
    .await;
    // The builtin row and the list row open.
    let html = ctx
        .page_at(&format!("{ROWS}?offen=movie-popular"))
        .await
        .replace("data-builtin=\"false\">", "data-builtin=\"false\" open>");
    std::fs::write(dir.join("reihen.html"), local(&html)).unwrap();

    // "Streamingdienste" as its own home page: a Netflix folder (landscape
    // tile in Netflix red with the TMDB logo) with two rows, open.
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(&ctx.pool)
        .await
        .unwrap();
    post(
        &ctx,
        COLLECTIONS,
        &[("step", "addcoll"), ("newc_title", "Streamingdienste")],
    )
    .await;
    let coll: Uuid = sqlx::query_scalar(
        "SELECT id FROM tivio.central_collections WHERE title = 'Streamingdienste'",
    )
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let (step, title, kind) = (
        format!("addfolder:{coll}"),
        format!("newf_title:{coll}"),
        format!("newf_kind:{coll}"),
    );
    post(
        &ctx,
        COLLECTIONS,
        &[("step", &step), (&title, "Netflix"), (&kind, "movie")],
    )
    .await;
    let folder: Uuid = sqlx::query_scalar(
        "SELECT id FROM tivio.central_collection_folders WHERE collection_id = $1",
    )
    .bind(coll)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let first: Uuid =
        sqlx::query_scalar("SELECT id FROM tivio.central_collection_rows WHERE folder_id = $1")
            .bind(folder)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    let (step, title, kind) = (
        format!("addrow:{folder}"),
        format!("newr_title:{folder}"),
        format!("newr_kind:{folder}"),
    );
    post(
        &ctx,
        COLLECTIONS,
        &[("step", &step), (&title, "Serien"), (&kind, "series")],
    )
    .await;
    let names = [
        ("coll", coll.to_string()),
        (&*format!("ctitle:{coll}"), "Streamingdienste".to_owned()),
        (&*format!("con:{coll}"), "1".to_owned()),
        (&*format!("cview:{coll}"), "HOME".to_owned()),
        ("folder", folder.to_string()),
        (&*format!("ftitle:{folder}"), "Netflix".to_owned()),
        (
            &*format!("fcover:{folder}"),
            "https://image.tmdb.org/t/p/original/pbpMk2JmcoNnQwx5JGpXngfoWtp.jpg".to_owned(),
        ),
        (&*format!("fshape:{folder}"), "LANDSCAPE".to_owned()),
        (&*format!("fcolor:{folder}"), "#E50914".to_owned()),
        ("row", first.to_string()),
        (&*format!("rtitle:{first}"), "Filme".to_owned()),
    ]
    .into_iter()
    .map(|(n, v)| (n.to_owned(), v))
    .collect::<Vec<(String, String)>>();
    let fields: Vec<(&str, &str)> = names
        .iter()
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    post(&ctx, COLLECTIONS, &fields).await;
    let html = ctx.page_at(&format!("{COLLECTIONS}?offen={folder}")).await;
    std::fs::write(dir.join("sammlungen.html"), local(&html)).unwrap();

    // Titles without rating, and one of Root's.
    for (tmdb, name, year) in [
        (880_901, "Der stille Wald", "2023"),
        (880_902, "Nachtzug nach Lissabon", "2013"),
        (880_903, "Kleine Helden", "2024"),
    ] {
        title_facts::note_unrated(Unrated {
            kind: Kind::Movie,
            tmdb,
            name: name.to_owned(),
            year: Some(year.to_owned()),
            poster: None,
            found: None,
        });
    }
    post(
        &ctx,
        RATINGS,
        &[
            ("aktion", "set"),
            ("kind", "movie"),
            ("tmdb", "880903"),
            ("fsk", "6"),
        ],
    )
    .await;
    let html = ctx.page_at(RATINGS).await;
    std::fs::write(dir.join("ohne-freigabe.html"), local(&html)).unwrap();

    sqlx::query("DELETE FROM tivio.title_ratings WHERE stremio_id = 'tmdb:880903'")
        .execute(&ctx.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(&ctx.pool)
        .await
        .unwrap();
    ctx.done().await;
}
