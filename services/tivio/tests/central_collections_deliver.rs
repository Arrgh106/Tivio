//! Delivering the seasonal collections to the profiles: every profile with
//! the Tivio add-on row gets the active collections as `tivio-` entries of
//! its `collections_json`, in place of the earlier ones (or at the front);
//! the profile's own entries stay exactly as they were, and nothing is
//! written when nothing changes.
//!
//! The collections and the switches are global rows, so the tests run one at
//! a time ([`LOCK`]).

mod common;

use jiff::civil::{Date, date};
use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::central_collections::deliver;
use uuid::Uuid;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const PUBLIC_URL: &str = "https://tivio.example";

/// Inside the Christmas window (12-01 .. 01-06).
const DECEMBER: Date = date(2026, 12, 10);
/// Outside it.
const MARCH: Date = date(2026, 3, 10);

struct Setup {
    pool: PgPool,
    admin: PgPool,
    user: Uuid,
    christmas: Uuid,
    christmas_folder: (Uuid, Uuid),
    always: Uuid,
    always_folder: (Uuid, Uuid),
}

async fn set_switch(pool: &PgPool, name: &str, on: bool) {
    let mut conn = pool.acquire().await.unwrap();
    tivio::tivio_settings::set_in(&mut conn, name, on)
        .await
        .unwrap();
}

async fn add_collection(
    pool: &PgPool,
    title: &str,
    window: Option<(&str, &str)>,
    position: i32,
    backdrop: Option<&str>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tivio.central_collections (title, window_start, window_end, position, backdrop_url)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(title)
    .bind(window.map(|w| w.0))
    .bind(window.map(|w| w.1))
    .bind(position)
    .bind(backdrop)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A folder with one row (titled like the folder): (folder, row).
async fn add_folder(pool: &PgPool, collection: Uuid, title: &str, kind: &str) -> (Uuid, Uuid) {
    let folder: Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_folders (collection_id, title)
         VALUES ($1, $2) RETURNING id",
    )
    .bind(collection)
    .bind(title)
    .fetch_one(pool)
    .await
    .unwrap();
    let row = add_row(pool, folder, title, kind, 0).await;
    (folder, row)
}

async fn add_row(pool: &PgPool, folder: Uuid, title: &str, kind: &str, position: i32) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_rows (folder_id, title, kind, rule, position)
         VALUES ($1, $2, $3, '{}', $4) RETURNING id",
    )
    .bind(folder)
    .bind(title)
    .bind(kind)
    .bind(position)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Two collections (Christmas with a window, one always active), both
/// switches on and one user whose profile 1 has the Tivio add-on row.
async fn setup(test: &str) -> Option<Setup> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let admin = common::admin_pool(&url).await;
    sqlx::query("DELETE FROM tivio.central_collections")
        .execute(&pool)
        .await
        .unwrap();
    set_switch(&pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
    let christmas = add_collection(
        &pool,
        "Weihnachten",
        Some(("12-01", "01-06")),
        0,
        Some("https://img.example/xmas.jpg"),
    )
    .await;
    let christmas_folder = add_folder(&pool, christmas, "Filme", "movie").await;
    let always = add_collection(&pool, "Immer", None, 1, None).await;
    let always_folder = add_folder(&pool, always, "Serien", "series").await;
    let (user, _) = common::create_user(&url).await;
    sqlx::query(
        "INSERT INTO public.addons (user_id, profile_id, url, name, managed_by)
         VALUES ($1, 1, 'https://tivio.example/addon/k/manifest.json', 'Tivio', 'tivio')",
    )
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    Some(Setup {
        pool,
        admin,
        user,
        christmas,
        christmas_folder,
        always,
        always_folder,
    })
}

impl Setup {
    async fn store(&self, collections: Value) {
        sqlx::query(
            "INSERT INTO public.collections (user_id, profile_id, collections_json, updated_at)
             VALUES ($1, 1, $2, '2020-01-01T00:00:00Z')
             ON CONFLICT (user_id, profile_id)
             DO UPDATE SET collections_json = EXCLUDED.collections_json,
                           updated_at = EXCLUDED.updated_at",
        )
        .bind(self.user)
        .bind(collections)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    /// The profile's collections and `updated_at` as text.
    async fn stored(&self) -> (Value, String) {
        sqlx::query_as(
            "SELECT collections_json, updated_at::text FROM public.collections
              WHERE user_id = $1 AND profile_id = 1",
        )
        .bind(self.user)
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    fn entry(
        &self,
        collection: Uuid,
        title: &str,
        (folder, row): (Uuid, Uuid),
        folder_title: &str,
        kind: &str,
    ) -> Value {
        let source = json!({
            "provider": "addon",
            "addonId": "org.tivio.sources",
            "type": kind,
            "catalogId": format!("tivio-collrow-{row}"),
            "title": folder_title,
        });
        json!({
            "id": format!("tivio-{collection}"),
            "title": title,
            "focusGlowEnabled": false,
            "pinToTop": false,
            "viewMode": "TABBED_GRID",
            "showAllTab": true,
            "folders": [{
                "id": format!("tivio-{folder}"),
                "title": folder_title,
                "tileShape": "POSTER",
                "hideTitle": false,
                "focusGifEnabled": false,
                "sources": [source],
                "catalogSources": [{
                    "addonId": "org.tivio.sources",
                    "type": kind,
                    "catalogId": format!("tivio-collrow-{row}"),
                }],
            }],
        })
    }

    fn christmas_entry(&self) -> Value {
        let mut entry = self.entry(
            self.christmas,
            "Weihnachten",
            self.christmas_folder,
            "Filme",
            "movie",
        );
        entry["backdropImageUrl"] = json!("https://img.example/xmas.jpg");
        entry
    }

    fn always_entry(&self) -> Value {
        self.entry(self.always, "Immer", self.always_folder, "Serien", "series")
    }
}

/// A user entry with fields Tivio does not know.
fn user_entry(id: &str) -> Value {
    json!({
        "id": id,
        "title": format!("Eigene {id}"),
        "futureField": {"nested": [1, 2, 3]},
        "folders": [{"id": "f", "title": "t", "tileShape": "poster", "sources": [
            {"provider": "tmdb", "tmdbSourceType": "LIST", "tmdbId": 7}
        ]}],
    })
}

#[tokio::test]
async fn adds_active_collection_keeps_user_entries() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("adds_active_collection_keeps_user_entries").await else {
        return;
    };
    s.store(json!([user_entry("a"), user_entry("b")])).await;

    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();

    let (stored, updated_at) = s.stored().await;
    // No earlier tivio- entries: the managed ones go to the front, in order.
    assert_eq!(
        stored,
        json!([
            s.christmas_entry(),
            s.always_entry(),
            user_entry("a"),
            user_entry("b")
        ])
    );
    assert_ne!(updated_at, "2020-01-01 00:00:00+00");

    // A profile without a collections row gets one.
    sqlx::query("DELETE FROM public.collections WHERE user_id = $1")
        .bind(s.user)
        .execute(&s.admin)
        .await
        .unwrap();
    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();
    let (stored, _) = s.stored().await;
    assert_eq!(stored, json!([s.christmas_entry(), s.always_entry()]));
}

#[tokio::test]
async fn removes_out_of_window() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("removes_out_of_window").await else {
        return;
    };
    // The managed entries sit between user entries: they are replaced there.
    s.store(json!([
        user_entry("a"),
        s.christmas_entry(),
        s.always_entry(),
        user_entry("b"),
    ]))
    .await;

    deliver(&s.pool, MARCH, PUBLIC_URL).await.unwrap();

    let (stored, _) = s.stored().await;
    assert_eq!(
        stored,
        json!([user_entry("a"), s.always_entry(), user_entry("b")])
    );

    // A disabled collection goes as well, and so does a stale tivio- entry
    // whose collection no longer exists.
    s.store(json!([
        user_entry("a"),
        {"id": "tivio-gone", "title": "Alt", "folders": []},
        user_entry("b"),
    ]))
    .await;
    sqlx::query("UPDATE tivio.central_collections SET enabled = false WHERE id = $1")
        .bind(s.always)
        .execute(&s.pool)
        .await
        .unwrap();
    deliver(&s.pool, MARCH, PUBLIC_URL).await.unwrap();
    let (stored, _) = s.stored().await;
    assert_eq!(stored, json!([user_entry("a"), user_entry("b")]));
}

#[tokio::test]
async fn app_edit_of_managed_entry_overwritten() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("app_edit_of_managed_entry_overwritten").await else {
        return;
    };
    let mut edited = s.christmas_entry();
    edited["title"] = json!("Umbenannt");
    edited["pinToTop"] = json!(true);
    edited["folders"][0]["sources"] = json!([]);
    s.store(json!([user_entry("a"), edited, s.always_entry()]))
        .await;

    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();

    let (stored, _) = s.stored().await;
    assert_eq!(
        stored,
        json!([user_entry("a"), s.christmas_entry(), s.always_entry()])
    );
}

#[tokio::test]
async fn second_round_writes_nothing() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("second_round_writes_nothing").await else {
        return;
    };
    s.store(json!([user_entry("a")])).await;
    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();
    let first = s.stored().await;

    // Pin the time stamp back: a write would move it.
    sqlx::query(
        "UPDATE public.collections SET updated_at = '2020-01-01T00:00:00Z'
          WHERE user_id = $1 AND profile_id = 1",
    )
    .bind(s.user)
    .execute(&s.admin)
    .await
    .unwrap();
    let written = deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();

    let (stored, updated_at) = s.stored().await;
    assert_eq!(stored, first.0);
    assert_eq!(updated_at, "2020-01-01 00:00:00+00");
    // Other profiles of the shared database may still take their first
    // delivery; this one did not count.
    let again = deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();
    assert_eq!(
        again, 0,
        "a third round wrote {again} profiles (second: {written})"
    );
}

#[tokio::test]
async fn catalogs_off_removes_managed() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("catalogs_off_removes_managed").await else {
        return;
    };
    s.store(json!([
        user_entry("a"),
        s.christmas_entry(),
        s.always_entry()
    ]))
    .await;
    set_switch(&s.pool, tivio::tivio_settings::SERVE_SERIES_META, false).await;

    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();

    let (stored, _) = s.stored().await;
    assert_eq!(stored, json!([user_entry("a")]));
    set_switch(&s.pool, tivio::tivio_settings::SERVE_SERIES_META, true).await;
}

#[tokio::test]
async fn unserved_profile_loses_managed_entries() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("unserved_profile_loses_managed_entries").await else {
        return;
    };

    // The Tivio row is switched off: the profile is not served any more.
    s.store(json!([
        user_entry("a"),
        s.christmas_entry(),
        user_entry("b")
    ]))
    .await;
    sqlx::query("UPDATE public.addons SET enabled = false WHERE user_id = $1")
        .bind(s.user)
        .execute(&s.pool)
        .await
        .unwrap();
    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();
    let (stored, _) = s.stored().await;
    assert_eq!(stored, json!([user_entry("a"), user_entry("b")]));

    // The Tivio row is gone: stale entries are removed as well.
    s.store(json!([s.always_entry(), user_entry("a")])).await;
    sqlx::query("DELETE FROM public.addons WHERE user_id = $1")
        .bind(s.user)
        .execute(&s.pool)
        .await
        .unwrap();
    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();
    let (stored, updated_at) = s.stored().await;
    assert_eq!(stored, json!([user_entry("a")]));
    assert_ne!(updated_at, "2020-01-01 00:00:00+00");

    // Nothing left to remove: no further write.
    sqlx::query(
        "UPDATE public.collections SET updated_at = '2020-01-01T00:00:00Z'
          WHERE user_id = $1 AND profile_id = 1",
    )
    .bind(s.user)
    .execute(&s.admin)
    .await
    .unwrap();
    deliver(&s.pool, DECEMBER, PUBLIC_URL).await.unwrap();
    let (_, updated_at) = s.stored().await;
    assert_eq!(updated_at, "2020-01-01 00:00:00+00");
}

/// A collection opened as home pages (`viewMode: "HOME"`) whose folder has
/// a tile (picture, color, shape) and two rows: delivered with exactly
/// these fields, a row per source with its title (`catalogSources` without
/// it); a folder without picture and color has neither field (never
/// `null`); a folder without rows is left out. The next round writes
/// nothing.
#[tokio::test]
async fn home_collection_with_tiles_and_rows() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("home_collection_with_tiles_and_rows").await else {
        return;
    };
    let streaming = add_collection(&s.pool, "Streamingdienste", None, 2, None).await;
    sqlx::query("UPDATE tivio.central_collections SET view_mode = 'HOME' WHERE id = $1")
        .bind(streaming)
        .execute(&s.pool)
        .await
        .unwrap();
    let (netflix, movies) = add_folder(&s.pool, streaming, "Netflix", "movie").await;
    sqlx::query(
        "UPDATE tivio.central_collection_folders
            SET cover_url = 'https://image.tmdb.org/t/p/original/netflix.png',
                tile_color = '#E50914', tile_shape = 'LANDSCAPE', position = 0
          WHERE id = $1",
    )
    .bind(netflix)
    .execute(&s.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE tivio.central_collection_rows SET title = 'Filme' WHERE id = $1")
        .bind(movies)
        .execute(&s.pool)
        .await
        .unwrap();
    let series = add_row(&s.pool, netflix, "Serien", "series", 1).await;
    let (plain, plain_row) = add_folder(&s.pool, streaming, "Ohne Kachel", "mixed").await;
    sqlx::query("UPDATE tivio.central_collection_folders SET position = 1 WHERE id = $1")
        .bind(plain)
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tivio.central_collection_folders (collection_id, title, position)
         VALUES ($1, 'Leer', 2)",
    )
    .bind(streaming)
    .execute(&s.pool)
    .await
    .unwrap();
    s.store(json!([user_entry("a")])).await;

    deliver(&s.pool, MARCH, PUBLIC_URL).await.unwrap();

    let source = |kind: &str, row: Uuid, title: &str| {
        json!({"provider": "addon", "addonId": "org.tivio.sources", "type": kind,
               "catalogId": format!("tivio-collrow-{row}"), "title": title})
    };
    let catalog = |kind: &str, row: Uuid| {
        json!({"addonId": "org.tivio.sources", "type": kind,
               "catalogId": format!("tivio-collrow-{row}")})
    };
    let expected = json!({
        "id": format!("tivio-{streaming}"),
        "title": "Streamingdienste",
        "focusGlowEnabled": false,
        "pinToTop": false,
        "viewMode": "HOME",
        "showAllTab": true,
        "folders": [
            {
                "id": format!("tivio-{netflix}"),
                "title": "Netflix",
                "coverImageUrl": "https://image.tmdb.org/t/p/original/netflix.png",
                "tileColor": "#E50914",
                "tileShape": "LANDSCAPE",
                "hideTitle": false,
                "focusGifEnabled": false,
                "sources": [source("movie", movies, "Filme"), source("series", series, "Serien")],
                "catalogSources": [catalog("movie", movies), catalog("series", series)],
            },
            {
                "id": format!("tivio-{plain}"),
                "title": "Ohne Kachel",
                "tileShape": "POSTER",
                "hideTitle": false,
                "focusGifEnabled": false,
                // A mixed row is a movie catalog (as the home rows).
                "sources": [source("movie", plain_row, "Ohne Kachel")],
                "catalogSources": [catalog("movie", plain_row)],
            },
        ],
    });
    let (stored, _) = s.stored().await;
    assert_eq!(
        stored,
        json!([s.always_entry(), expected, user_entry("a")]),
        "{stored:#}"
    );

    // Byte for byte the same: the next round writes nothing.
    sqlx::query(
        "UPDATE public.collections SET updated_at = '2020-01-01T00:00:00Z'
          WHERE user_id = $1 AND profile_id = 1",
    )
    .bind(s.user)
    .execute(&s.admin)
    .await
    .unwrap();
    deliver(&s.pool, MARCH, PUBLIC_URL).await.unwrap();
    let (again, updated_at) = s.stored().await;
    assert_eq!(again, stored);
    assert_eq!(updated_at, "2020-01-01 00:00:00+00");
}

#[tokio::test]
async fn folder_with_logo_gets_the_tile_picture() {
    let _guard = LOCK.lock().await;
    let Some(s) = setup("folder_with_logo_gets_the_tile_picture").await else {
        return;
    };
    let logo = "https://image.tmdb.org/t/p/original/wwemzKWzjKYJFfCeiB57q3r4Bcm.svg";
    let (folder, _) = s.always_folder;
    // The logo wins over an own picture.
    sqlx::query(
        "UPDATE tivio.central_collection_folders
            SET tile_logo = $2, cover_url = 'https://img.example/own.png',
                tile_color = '#E50914', tile_shape = 'LANDSCAPE'
          WHERE id = $1",
    )
    .bind(folder)
    .bind(logo)
    .execute(&s.pool)
    .await
    .unwrap();

    deliver(&s.pool, MARCH, PUBLIC_URL).await.unwrap();

    let (stored, _) = s.stored().await;
    let delivered = &stored[0]["folders"][0];
    let expected =
        tivio::tile_image::tile_url(PUBLIC_URL, folder, logo, Some("#E50914"), "LANDSCAPE");
    assert_eq!(delivered["coverImageUrl"], json!(expected), "{stored:#}");
    assert!(expected.starts_with(&format!("{PUBLIC_URL}/tiles/{folder}-")));
    assert_eq!(delivered["tileColor"], "#E50914");
    assert_eq!(delivered["tileShape"], "LANDSCAPE");

    // A logo that is not on TMDB's image server is refused.
    let refused = sqlx::query(
        "UPDATE tivio.central_collection_folders SET tile_logo = 'https://img.example/x.png' WHERE id = $1",
    )
    .bind(folder)
    .execute(&s.pool)
    .await;
    assert!(refused.is_err());

    // Without the logo, the own picture again.
    sqlx::query("UPDATE tivio.central_collection_folders SET tile_logo = NULL WHERE id = $1")
        .bind(folder)
        .execute(&s.pool)
        .await
        .unwrap();
    deliver(&s.pool, MARCH, PUBLIC_URL).await.unwrap();
    let (stored, _) = s.stored().await;
    assert_eq!(
        stored[0]["folders"][0]["coverImageUrl"],
        "https://img.example/own.png"
    );
}
