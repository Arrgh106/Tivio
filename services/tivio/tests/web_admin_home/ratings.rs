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

async fn rating(pool: &sqlx::PgPool) -> Option<(i16, String)> {
    sqlx::query_as(
        "SELECT fsk, set_by FROM tivio.title_ratings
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
    assert_eq!((fsk, by.as_str()), (12, tivio::db::ROOT_LABEL));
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
    assert_eq!(rating(&ctx.pool).await.unwrap().0, 12);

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
