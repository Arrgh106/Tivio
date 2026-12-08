//! The tab "Ohne Freigabe" of Root's page "Startseite"
//! (`/manage/verwaltung/startseite/ohne-freigabe`): titles left out of
//! age-filtered rows for want of a rating, and Root's own ratings.

use axum::http::StatusCode;
use serde_json::Value;
use tivio::title_facts::{self, Unrated};
use tivio::tmdb_discover::Kind;

use crate::rows::{send, setup, user_browser};

const PAGE: &str = "/manage/verwaltung/startseite/ohne-freigabe";
/// A TMDB id no other test uses.
const TMDB: u64 = 880_777;

async fn rating(pool: &sqlx::PgPool) -> Option<(String, String)> {
    sqlx::query_as(
        "SELECT country || ':' || certification, set_by FROM tivio.title_ratings
          WHERE kind = 'movie' AND stremio_id = $1",
    )
    .bind(format!("tmdb:{TMDB}"))
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn audit(pool: &sqlx::PgPool) -> Vec<(String, String, Value)> {
    sqlx::query_as(
        "SELECT action, target, details FROM tivio.audit_log
          WHERE actor_kind = 'root' AND target = $1 ORDER BY id",
    )
    .bind(format!("title:movie:tmdb:{TMDB}"))
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn unrated_titles_can_be_rated_and_reset() {
    let Some(ctx) = setup("kt_ratings").await else {
        return;
    };
    let pool = ctx.pool.clone();
    let clean = || async {
        sqlx::query("DELETE FROM tivio.title_ratings WHERE stremio_id = $1")
            .bind(format!("tmdb:{TMDB}"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM tivio.audit_log WHERE target = $1")
            .bind(format!("title:movie:tmdb:{TMDB}"))
            .execute(&pool)
            .await
            .unwrap();
    };
    clean().await;
    title_facts::note_unrated(Unrated {
        kind: Kind::Movie,
        tmdb: TMDB,
        name: "Ohne Freigabe Film".to_owned(),
        year: Some("2024".to_owned()),
        poster: None,
        found: None,
    });
    let html = ctx.page_at(PAGE).await;
    assert!(html.contains("Ohne Freigabe Film"), "{html}");
    assert!(
        html.contains(&format!("data-title=\"movie:{TMDB}\"")),
        "{html}"
    );
    // The tab shows how many there are.
    assert!(html.contains("data-unrated-count"), "{html}");
    // No rating is preselected for an unrated title (never FSK 0 by mistake).
    let row = html
        .split(&format!("data-title=\"movie:{TMDB}\""))
        .nth(1)
        .and_then(|rest| rest.split("</li>").next())
        .unwrap();
    assert!(
        row.contains(r#"<option value="" selected disabled>"#),
        "{row}"
    );
    assert!(!row.contains(r#"" selected>FSK"#), "{row}");
    // The same control size as the other admin fields.
    assert!(row.contains("home-control"), "{row}");

    // Root only, with CSRF.
    let tmdb = TMDB.to_string();
    let set = [
        ("aktion", "set"),
        ("kind", "movie"),
        ("tmdb", tmdb.as_str()),
        ("fsk", "12"),
    ];
    let user = user_browser(ctx.owner);
    let (status, ..) = send(&ctx.app, user.get(PAGE)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, ..) = send(&ctx.app, user.post_to(PAGE, &set, true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, ..) = send(&ctx.app, ctx.root.post_to(PAGE, &set, false)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(rating(&ctx.pool).await, None);

    // Set: stored, gone from the list, listed as Root's own, audited.
    let (status, _, location) = send(&ctx.app, ctx.root.post_to(PAGE, &set, true)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some(&*format!("{PAGE}?hinweis=set")));
    let (fsk, by) = rating(&ctx.pool).await.unwrap();
    assert_eq!(
        (fsk.as_str(), by.as_str()),
        ("DE:12", tivio::db::ROOT_LABEL)
    );
    assert!(
        !title_facts::unrated()
            .iter()
            .any(|u| u.tmdb == TMDB && u.kind == Kind::Movie)
    );
    let html = ctx.page_at(&location.unwrap()).await;
    assert!(html.contains("data-ratings-notice"), "{html}");
    assert!(html.contains("Zurücksetzen"), "{html}");
    assert!(
        html.contains(&format!("data-title=\"movie:{TMDB}\"")),
        "{html}"
    );

    // No rating chosen: refused, the search stays.
    let none = [
        ("aktion", "set"),
        ("kind", "movie"),
        ("tmdb", tmdb.as_str()),
        ("fsk", ""),
        ("q", "matrix"),
        ("art", "series"),
    ];
    let (status, html, _) = send(&ctx.app, ctx.root.post_to(PAGE, &none, true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("FSK 0, 6, 12, 16 oder 18"), "{html}");
    assert!(html.contains(r#"value="matrix""#), "{html}");
    assert!(
        html.contains(r#"<option value="series" selected>"#),
        "{html}"
    );

    // An invalid rating is refused.
    let bad = [
        ("aktion", "set"),
        ("kind", "movie"),
        ("tmdb", tmdb.as_str()),
        ("fsk", "14"),
    ];
    let (status, html, _) = send(&ctx.app, ctx.root.post_to(PAGE, &bad, true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("FSK 0, 6, 12, 16 oder 18"), "{html}");
    assert_eq!(rating(&ctx.pool).await.unwrap().0, "DE:12");

    // Reset.
    let clear = [
        ("aktion", "clear"),
        ("kind", "movie"),
        ("tmdb", tmdb.as_str()),
    ];
    let (status, ..) = send(&ctx.app, ctx.root.post_to(PAGE, &clear, true)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(rating(&ctx.pool).await, None);
    let actions: Vec<String> = audit(&ctx.pool).await.into_iter().map(|a| a.0).collect();
    assert_eq!(actions, ["title_rating.set", "title_rating.clear"]);
    clean().await;
    ctx.done().await;
}

/// Stores the server's country (`None`: Germany) and drops what depends
/// on it.
async fn set_country(pool: &sqlx::PgPool, country: Option<&str>) {
    sqlx::query("DELETE FROM tivio.tivio_settings WHERE name = 'country'")
        .execute(pool)
        .await
        .unwrap();
    if let Some(country) = country {
        sqlx::query("INSERT INTO tivio.tivio_settings (name, value) VALUES ('country', $1)")
            .bind(serde_json::json!(country))
            .execute(pool)
            .await
            .unwrap();
    }
    tivio::locale::forget();
    tivio::certifications::forget();
    tivio::catalog::forget_all_lists();
}

/// The select of a title's form.
fn title_row(html: &str, kind: &str, tmdb: u64) -> String {
    html.split(&format!("data-title=\"{kind}:{tmdb}\""))
        .nth(1)
        .and_then(|rest| rest.split("</li>").next())
        .unwrap()
        .to_owned()
}

/// A server in the USA: the rows offer the US ladder of their kind (no FSK),
/// a German limit of before is kept and warned about, a US limit is saved;
/// the ratings page offers the US ladder, shows a German rating as another
/// country's and sets a US one.
#[tokio::test]
async fn page_offers_the_ladder_of_the_country() {
    let Some(ctx) = setup("kt_ratings_country").await else {
        return;
    };
    let pool = ctx.pool.clone();
    let clean = || async {
        for id in [TMDB, TMDB + 1] {
            sqlx::query("DELETE FROM tivio.title_ratings WHERE stremio_id = $1")
                .bind(format!("tmdb:{id}"))
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("DELETE FROM tivio.audit_log WHERE target = $1")
            .bind(format!("title:movie:tmdb:{TMDB}"))
            .execute(&pool)
            .await
            .unwrap();
    };
    clean().await;
    set_country(&ctx.pool, Some("US")).await;
    sqlx::query(
        "UPDATE tivio.catalog_rows SET filters = '{\"max_fsk\": 12}' WHERE id = 'movie-trending'",
    )
    .execute(&ctx.pool)
    .await
    .unwrap();

    let html = ctx.page_at("/manage/verwaltung/startseite").await;
    let select = |id: &str| -> String {
        html.split(&format!("name=\"ffsk:{id}\""))
            .nth(1)
            .and_then(|rest| rest.split("</select>").next())
            .unwrap()
            .to_owned()
    };
    let movies = select("movie-popular");
    assert!(
        movies.contains(r#"<option value="PG-13">PG-13</option>"#),
        "{movies}"
    );
    assert!(!movies.contains("FSK"), "{movies}");
    assert!(!movies.contains("NR"), "no \"no rating\" entry: {movies}");
    let series = select("series-popular");
    assert!(
        series.contains(r#"<option value="TV-14">TV-14</option>"#),
        "{series}"
    );
    assert!(!series.contains("PG-13"), "{series}");
    assert!(!series.contains("NR"), "{series}");
    // The German limit: kept as such, with a warning on the row.
    let german = select("movie-trending");
    assert!(
        german.contains(
            r#"<option value="keep" selected>FSK 12 (DE): andere Land-Einstellung</option>"#
        ),
        "{german}"
    );
    assert!(html.contains("data-rating-foreign"), "{html}");
    assert!(
        html.contains("bis FSK 12 (DE): anderes Land, alles ausgeblendet"),
        "{html}"
    );

    // A US limit is saved; an FSK value is refused.
    let post = |value: &'static str| {
        ctx.root.post_to(
            "/manage/verwaltung/startseite",
            &[
                ("row", "movie-popular"),
                ("name:movie-popular", "Beliebte Filme"),
                ("on:movie-popular", "1"),
                ("ff:movie-popular", "1"),
                ("ffsk:movie-popular", value),
            ],
            true,
        )
    };
    let (status, html, _) = send(&ctx.app, post("12")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Liste des eingestellten Landes"), "{html}");
    let (status, ..) = send(&ctx.app, post("PG-13")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let filters: Value =
        sqlx::query_scalar("SELECT filters FROM tivio.catalog_rows WHERE id = 'movie-popular'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(
        filters,
        serde_json::json!({"max_rating": {"country": "US", "certification": "PG-13"}})
    );
    // Saving the German row unchanged keeps its limit.
    let (status, ..) = send(
        &ctx.app,
        ctx.root.post_to(
            "/manage/verwaltung/startseite",
            &[
                ("row", "movie-trending"),
                ("name:movie-trending", "Im Trend"),
                ("on:movie-trending", "1"),
                ("ff:movie-trending", "1"),
                ("ffsk:movie-trending", "keep"),
            ],
            true,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let filters: Value =
        sqlx::query_scalar("SELECT filters FROM tivio.catalog_rows WHERE id = 'movie-trending'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    // (Unchanged, so not written again: still the German limit.)
    assert_eq!(
        tivio::home_source::stored_filters(&filters)
            .unwrap()
            .max_rating,
        Some(tivio::home_source::MaxRating::fsk(12))
    );

    // Ratings: a German one of before is another country's.
    title_facts::set_rating(
        &ctx.pool,
        Kind::Movie,
        TMDB + 1,
        &title_facts::ManualRating::new("DE", "16"),
        "root",
    )
    .await
    .unwrap();
    title_facts::note_unrated(Unrated {
        kind: Kind::Movie,
        tmdb: TMDB,
        name: "Ohne Freigabe Film".to_owned(),
        year: None,
        poster: None,
        found: Some("M/PG".to_owned()),
    });
    let html = ctx.page_at(PAGE).await;
    let row = title_row(&html, "movie", TMDB);
    assert!(
        row.contains(r#"<option value="" selected disabled>"#),
        "{row}"
    );
    assert!(row.contains(r#"<option value="R">R</option>"#), "{row}");
    assert!(
        row.contains("Freigabe „M/PG“ steht nicht in der Liste des Landes"),
        "{row}"
    );
    assert!(!row.contains("FSK"), "{row}");
    let row = title_row(&html, "movie", TMDB + 1);
    assert!(
        row.contains("FSK 16 (DE): andere Land-Einstellung, gilt nicht"),
        "{row}"
    );
    assert!(
        row.contains(r#"<option value="" selected disabled>"#),
        "{row}"
    );

    let tmdb = TMDB.to_string();
    let set = |value: &'static str| {
        [
            ("aktion", "set"),
            ("kind", "movie"),
            ("tmdb", tmdb.clone().leak() as &str),
            ("fsk", value),
        ]
    };
    let (status, html, _) = send(&ctx.app, ctx.root.post_to(PAGE, &set("12"), true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("Liste des eingestellten Landes"), "{html}");
    let (status, ..) = send(&ctx.app, ctx.root.post_to(PAGE, &set("R"), true)).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(rating(&ctx.pool).await.unwrap().0, "US:R");
    let details: Vec<Value> = audit(&ctx.pool).await.into_iter().map(|a| a.2).collect();
    assert_eq!(
        details,
        [serde_json::json!({"country": "US", "certification": "R"})]
    );

    set_country(&ctx.pool, None).await;
    clean().await;
    ctx.done().await;
}
