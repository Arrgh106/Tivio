//! The reconciler of the central integrations against the test database:
//! Root's standards reach every profile of every account that follows them,
//! own adjustments stay (spec "Zentrale Integrationen", sections 1–2).
//!
//! The standards are global, so the tests take turns ([`TURN`]); a run
//! also touches the profiles other tests left in the shared database, so
//! counts are only compared exactly where nothing else can change.

mod common;

use serde_json::{Value, json};
use sqlx::PgPool;
use tivio::UserId;
use tivio::integrations::reconcile::{self, Report};
use tivio::integrations::store;
use tivio::settings_schema::{self as schema, Platform};
use tokio::sync::Mutex;

const KEY: [u8; 32] = common::SECRET_KEY;
static TURN: Mutex<()> = Mutex::const_new(());

const LANG: &str = "tmdb_settings.tmdb_language";
const AMOLED: &str = "theme_settings.amoled_mode";

struct Db {
    url: String,
    pool: PgPool,
    admin: PgPool,
}

async fn setup(test: &str) -> Option<Db> {
    let url = common::db_url(test)?;
    let pool = common::pool(&url).await;
    let admin = common::admin_pool(&url).await;
    clear_standards(&pool).await;
    Some(Db { url, pool, admin })
}

async fn clear_standards(pool: &PgPool) {
    sqlx::query("DELETE FROM tivio.integration_standards")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tivio.integration_standard_keys")
        .execute(pool)
        .await
        .unwrap();
}

fn tv(entries: &[(&str, Value)]) -> Value {
    let mut blob =
        json!({"version": 1, "features": {"unknown_feature": {"x": {"type": "int", "value": 5}}}});
    for (path, value) in entries {
        let field = Platform::Tv.schema().field(path).expect("known path");
        schema::write(
            Platform::Tv.schema(),
            &mut blob,
            path,
            &field.blob_type,
            value.clone(),
        );
    }
    blob
}

fn mobile(entries: &[(&str, Value)]) -> Value {
    let mut blob = json!({"version": 4, "features": {}});
    for (path, value) in entries {
        let field = Platform::Mobile.schema().field(path).expect("known path");
        schema::write(
            Platform::Mobile.schema(),
            &mut blob,
            path,
            &field.blob_type,
            value.clone(),
        );
    }
    blob
}

fn value_at(platform: Platform, blob: &Value, path: &str) -> Option<Value> {
    schema::stored(platform.schema(), path, blob)
}

impl Db {
    async fn user(&self) -> UserId {
        common::create_user(&self.url).await.0
    }

    async fn profile(&self, user: UserId, index: i32, name: &str) {
        sqlx::query(
            "INSERT INTO public.profiles (user_id, profile_index, profile_id, name)
             VALUES ($1, $2, $2, $3)",
        )
        .bind(user)
        .bind(index)
        .bind(name)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    /// The app pushes `blob` (insert or overwrite, unguarded).
    async fn push(&self, user: UserId, profile: i32, platform: &str, blob: &Value) {
        sqlx::query(
            "INSERT INTO public.profile_settings_blobs (user_id, profile_id, platform, settings_json)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, profile_id, platform)
             DO UPDATE SET settings_json = excluded.settings_json, updated_at = clock_timestamp()",
        )
        .bind(user)
        .bind(profile)
        .bind(platform)
        .bind(blob)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    /// A device state that existed before the introduction (seen).
    async fn existing(&self, user: UserId, profile: i32, platform: &str, blob: &Value) {
        self.push(user, profile, platform, blob).await;
        sqlx::query("SELECT tivio.integration_mark_seen($1, $2, $3)")
            .bind(user)
            .bind(profile)
            .bind(platform)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn blob(&self, user: UserId, profile: i32, platform: &str) -> Option<Value> {
        sqlx::query_scalar(
            "SELECT settings_json FROM public.profile_settings_blobs
              WHERE user_id = $1 AND profile_id = $2 AND platform = $3",
        )
        .bind(user)
        .bind(profile)
        .bind(platform)
        .fetch_optional(&self.admin)
        .await
        .unwrap()
    }

    async fn stand(&self, user: UserId, profile: i32, platform: &str) -> String {
        sqlx::query_scalar(
            "SELECT updated_at::text FROM public.profile_settings_blobs
              WHERE user_id = $1 AND profile_id = $2 AND platform = $3",
        )
        .bind(user)
        .bind(profile)
        .bind(platform)
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    async fn set_key(&self, user: UserId, profile: i32, provider: &str, field: &str, key: &str) {
        sqlx::query(
            "INSERT INTO public.provider_credentials (user_id, profile_id, provider, credential_json)
             VALUES ($1, $2, $3, jsonb_build_object($4::text, $5::text))",
        )
        .bind(user)
        .bind(profile)
        .bind(provider)
        .bind(field)
        .bind(key)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn key(&self, user: UserId, profile: i32, provider: &str) -> Option<Value> {
        sqlx::query_scalar(
            "SELECT credential_json FROM public.provider_credentials
              WHERE user_id = $1 AND profile_id = $2 AND provider = $3",
        )
        .bind(user)
        .bind(profile)
        .bind(provider)
        .fetch_optional(&self.admin)
        .await
        .unwrap()
    }

    async fn standards(&self, values: &[(&str, Option<Value>)]) {
        let changes: Vec<(String, Option<Value>)> = values
            .iter()
            .map(|(id, v)| ((*id).to_owned(), v.clone()))
            .collect();
        store::save_values(&self.pool, &changes).await.unwrap();
    }

    async fn standard_key(&self, provider: &str, field: &str, key: Option<&str>) {
        store::save_key(&self.pool, &KEY, provider, field, key)
            .await
            .unwrap();
    }

    /// Moves every ledger entry of `user` back by `minutes`.
    async fn backdate_ledger(&self, user: UserId, minutes: i32) {
        sqlx::query(
            "UPDATE tivio.integration_ledger
                SET created_at = created_at - make_interval(mins => $2),
                    last_at = last_at - make_interval(mins => $2)
              WHERE user_id = $1",
        )
        .bind(user)
        .bind(minutes)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn run(&self) -> Report {
        reconcile::run_once(&self.pool, &KEY).await.unwrap()
    }

    async fn done(self) {
        clear_standards(&self.pool).await;
        self.admin.close().await;
    }
}

#[tokio::test]
async fn distributes_to_all_profiles_of_all_accounts() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("distributes_to_all_profiles_of_all_accounts").await else {
        return;
    };
    let (a, b) = (db.user().await, db.user().await);
    db.profile(a, 2, "Kinder").await;
    // New device states with the apps' own defaults.
    db.push(a, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.push(a, 2, "tv", &tv(&[(LANG, json!("it"))])).await;
    db.push(b, 1, "mobile", &mobile(&[(LANG, json!("en"))]))
        .await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("introdb", "api_key", Some("  ik-1 \n"))
        .await;

    let report = db.run().await;
    assert!(report.written >= 3, "{report:?}");
    assert!(report.keys_put >= 3, "{report:?}");
    for (user, profile, platform) in [
        (a, 1, Platform::Tv),
        (a, 2, Platform::Tv),
        (b, 1, Platform::Mobile),
    ] {
        let blob = db.blob(user, profile, platform.rpc_name()).await.unwrap();
        assert_eq!(value_at(platform, &blob, LANG), Some(json!("de")));
        assert_eq!(
            db.key(user, profile, "introdb").await,
            Some(json!({"api_key": "ik-1"}))
        );
    }
    // Other content of the device state stays.
    let blob = db.blob(a, 1, "tv").await.unwrap();
    assert_eq!(
        blob["features"]["unknown_feature"],
        json!({"x": {"type": "int", "value": 5}})
    );
    db.done().await;
}

#[tokio::test]
async fn keeps_own_adaptation() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("keeps_own_adaptation").await else {
        return;
    };
    let user = db.user().await;
    db.existing(user, 1, "tv", &tv(&[(LANG, json!("it"))]))
        .await;
    db.set_key(user, 1, "introdb", "api_key", "eigen").await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    let stand = db.stand(user, 1, "tv").await;

    db.run().await;
    // Root saves again with another value: still the profile's own.
    db.standards(&[("tmdb_language", Some(json!("fr")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-2")).await;
    db.run().await;

    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("it")));
    assert_eq!(db.stand(user, 1, "tv").await, stand);
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "eigen"}))
    );
    db.done().await;
}

#[tokio::test]
async fn stale_writeback_follows_again() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("stale_writeback_follows_again").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.run().await;
    let old = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &old, LANG), Some(json!("de")));

    db.standards(&[("tmdb_language", Some(json!("fr")))]).await;
    db.run().await;
    // The app pushes back its old state (with the earlier standard).
    db.push(user, 1, "tv", &old).await;
    db.run().await;

    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("fr")));
    db.done().await;
}

const ENABLED: &str = "tmdb_settings.tmdb_enabled";

#[tokio::test]
async fn user_can_switch_off_after_distribution() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("user_can_switch_off_after_distribution").await else {
        return;
    };
    let user = db.user().await;
    // Root turns TMDB on (tv.json default: off); it reaches the device.
    db.push(user, 1, "tv", &tv(&[(ENABLED, json!(false))]))
        .await;
    db.standards(&[("tmdb_enabled", Some(json!(true)))]).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(true)));

    // Later the family member turns it off in the app: the app default,
    // but Tivio distributed `true` here long ago, so it is their own.
    db.backdate_ledger(user, 11).await;
    db.push(user, 1, "tv", &tv(&[(ENABLED, json!(false))]))
        .await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(false)));
    let mine: Vec<_> = reconcile::deviations(&db.pool, &KEY)
        .await
        .unwrap()
        .into_iter()
        .filter(|d| d.user_id == user)
        .collect();
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].settings, vec!["tmdb_enabled".to_owned()]);
    db.done().await;
}

#[tokio::test]
async fn standard_change_after_grace_reaches_followers() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("standard_change_after_grace_reaches_followers").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.run().await;
    // An hour later Root changes the standard: the profile still has the
    // value Tivio distributed last, so it follows.
    db.backdate_ledger(user, 60).await;
    db.standards(&[("tmdb_language", Some(json!("fr")))]).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("fr")));
    let deviations = reconcile::deviations(&db.pool, &KEY).await.unwrap();
    assert!(
        !deviations.iter().any(|d| d.user_id == user),
        "{deviations:?}"
    );
    db.done().await;
}

#[tokio::test]
async fn back_to_earlier_standard_refreshes() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("back_to_earlier_standard_refreshes").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    // A, B and A again, each long after the one before, then C.
    for lang in ["de", "fr", "de", "it"] {
        db.standards(&[("tmdb_language", Some(json!(lang)))]).await;
        db.run().await;
        let blob = db.blob(user, 1, "tv").await.unwrap();
        assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!(lang)));
        db.backdate_ledger(user, 11).await;
    }
    db.done().await;
}

#[tokio::test]
async fn old_standard_value_after_grace_is_own() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("old_standard_value_after_grace_is_own").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(ENABLED, json!(false))]))
        .await;
    // Root's standard was off, then on: both reached the device.
    db.standards(&[("tmdb_enabled", Some(json!(false)))]).await;
    db.run().await;
    db.standards(&[("tmdb_enabled", Some(json!(true)))]).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(true)));

    // Long after, the family member turns it off: the earlier standard,
    // now their own.
    db.backdate_ledger(user, 11).await;
    db.push(user, 1, "tv", &tv(&[(ENABLED, json!(false))]))
        .await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(false)));
    let mine: Vec<_> = reconcile::deviations(&db.pool, &KEY)
        .await
        .unwrap()
        .into_iter()
        .filter(|d| d.user_id == user)
        .collect();
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].settings, vec!["tmdb_enabled".to_owned()]);
    db.done().await;
}

#[tokio::test]
async fn stale_default_within_grace_follows() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("stale_default_within_grace_follows").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(ENABLED, json!(false))]))
        .await;
    db.standards(&[("tmdb_enabled", Some(json!(true)))]).await;
    db.run().await;

    // Shortly after, the app writes back its state from before the
    // distribution (the default): the standard is put back.
    db.backdate_ledger(user, 9).await;
    db.push(user, 1, "tv", &tv(&[(ENABLED, json!(false))]))
        .await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(true)));
    // Not stored at all within the grace period: also the standard.
    db.push(user, 1, "tv", &tv(&[])).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(true)));
    db.done().await;
}

#[tokio::test]
async fn conflict_is_retried_next_round() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("conflict_is_retried_next_round").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "mobile", &mobile(&[(LANG, json!("en"))]))
        .await;
    db.push(
        user,
        1,
        "tv",
        &tv(&[(LANG, json!("en")), (AMOLED, json!(false))]),
    )
    .await;
    // The TV app writes while the round runs: right after the round has
    // dealt with the mobile state (read before, written after).
    sqlx::query(&format!(
        "CREATE OR REPLACE FUNCTION public.test_integration_tv_push() RETURNS trigger
             LANGUAGE plpgsql SECURITY DEFINER AS $$
         BEGIN
             UPDATE public.profile_settings_blobs
                SET settings_json = jsonb_set(settings_json, '{{features,theme_settings,amoled_mode,value}}', 'true'),
                    updated_at = clock_timestamp()
              WHERE user_id = '{user}' AND profile_id = 1 AND platform = 'tv';
             RETURN NULL;
         END $$"
    ))
    .execute(&db.admin)
    .await
    .unwrap();
    sqlx::query(&format!(
        "CREATE TRIGGER test_integration_tv_push AFTER INSERT ON tivio.integration_seen
             FOR EACH ROW WHEN (NEW.user_id = '{user}' AND NEW.platform = 'mobile')
             EXECUTE FUNCTION public.test_integration_tv_push()"
    ))
    .execute(&db.admin)
    .await
    .unwrap();
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;

    let first = db.run().await;
    sqlx::query("DROP TRIGGER test_integration_tv_push ON tivio.integration_seen")
        .execute(&db.admin)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION public.test_integration_tv_push()")
        .execute(&db.admin)
        .await
        .unwrap();
    assert_eq!(first.conflicts, 1, "{first:?}");
    let tv_blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &tv_blob, LANG), Some(json!("en")));
    assert_eq!(value_at(Platform::Tv, &tv_blob, AMOLED), Some(json!(true)));
    let mobile_blob = db.blob(user, 1, "mobile").await.unwrap();
    assert_eq!(
        value_at(Platform::Mobile, &mobile_blob, LANG),
        Some(json!("de"))
    );

    // Next round: the TV state is written, the app's change stays.
    let second = db.run().await;
    assert_eq!(second.conflicts, 0, "{second:?}");
    let tv_blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &tv_blob, LANG), Some(json!("de")));
    assert_eq!(value_at(Platform::Tv, &tv_blob, AMOLED), Some(json!(true)));
    assert_eq!(
        tv_blob["features"]["unknown_feature"],
        json!({"x": {"type": "int", "value": 5}})
    );
    db.done().await;
}

#[tokio::test]
async fn profile_without_blob_gets_keys_then_blob_later() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("profile_without_blob_gets_keys_then_blob_later").await else {
        return;
    };
    let user = db.user().await;
    db.standards(&[("mdblist_enabled", Some(json!(true)))])
        .await;
    db.standard_key("mdblist", "api_key", Some("mk-1")).await;

    db.run().await;
    assert_eq!(
        db.key(user, 1, "mdblist").await,
        Some(json!({"api_key": "mk-1"}))
    );
    assert_eq!(db.blob(user, 1, "tv").await, None);
    assert_eq!(db.blob(user, 1, "mobile").await, None);

    // The app starts for the first time and sends its defaults.
    let path = "mdblist_settings.mdblist_enabled";
    db.push(user, 1, "tv", &tv(&[(path, json!(false))])).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, path), Some(json!(true)));
    db.done().await;
}

#[tokio::test]
async fn root_removes_key_deletes_only_followers() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("root_removes_key_deletes_only_followers").await else {
        return;
    };
    let user = db.user().await;
    db.profile(user, 2, "Eigen").await;
    db.profile(user, 3, "Alt").await;
    db.set_key(user, 2, "introdb", "api_key", "eigen").await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    // Profiles 1 and 3 follow: Root changes the key, they get the new one.
    db.standard_key("introdb", "api_key", Some("ik-2")).await;
    db.run().await;
    assert_eq!(
        db.key(user, 3, "introdb").await,
        Some(json!({"api_key": "ik-2"}))
    );

    db.standard_key("introdb", "api_key", None).await;
    let report = db.run().await;
    assert!(report.keys_deleted >= 2, "{report:?}");
    assert_eq!(db.key(user, 1, "introdb").await, None);
    assert_eq!(db.key(user, 3, "introdb").await, None);
    assert_eq!(
        db.key(user, 2, "introdb").await,
        Some(json!({"api_key": "eigen"}))
    );
    db.done().await;
}

#[tokio::test]
async fn mirrored_key_stays_and_counts_as_stored() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("mirrored_key_stays_and_counts_as_stored").await else {
        return;
    };
    let user = db.user().await;
    // An older app mirrors its own MDBList key in the device state and has
    // no credential row.
    let mut blob = tv(&[(LANG, json!("en"))]);
    blob["features"]["mdblist_settings"] =
        json!({"mdblist_api_key": {"type": "string", "value": "eigen-mk"}});
    db.existing(user, 1, "tv", &blob).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("mdblist", "api_key", Some("mk-1")).await;

    db.run().await;
    assert_eq!(db.key(user, 1, "mdblist").await, None);
    let written = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &written, LANG), Some(json!("de")));
    assert_eq!(
        written["features"]["mdblist_settings"],
        blob["features"]["mdblist_settings"]
    );
    let mine: Vec<_> = reconcile::deviations(&db.pool, &KEY)
        .await
        .unwrap()
        .into_iter()
        .filter(|d| d.user_id == user)
        .collect();
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!(mine[0].keys, vec!["mdblist".to_owned()]);
    db.done().await;
}

#[tokio::test]
async fn deviations_lists_own_values() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("deviations_lists_own_values").await else {
        return;
    };
    let user = db.user().await;
    db.profile(user, 2, "Kinder").await;
    // Profile 1: own language and own key; profile 2 follows.
    db.existing(user, 1, "tv", &tv(&[(LANG, json!("it"))]))
        .await;
    db.existing(user, 1, "mobile", &mobile(&[(LANG, json!("it"))]))
        .await;
    db.set_key(user, 1, "introdb", "api_key", "eigen").await;
    db.existing(user, 2, "tv", &tv(&[(LANG, json!("en"))]))
        .await;
    db.standards(&[
        ("tmdb_language", Some(json!("de"))),
        ("tmdb_enabled", Some(json!(true))),
    ])
    .await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;

    let mine: Vec<_> = reconcile::deviations(&db.pool, &KEY)
        .await
        .unwrap()
        .into_iter()
        .filter(|d| d.user_id == user)
        .collect();
    assert_eq!(mine.len(), 1, "{mine:?}");
    let d = &mine[0];
    assert_eq!(d.profile_id, 1);
    assert!(d.email.starts_with("test-"));
    assert_eq!(d.settings, vec!["tmdb_language".to_owned()]);
    assert_eq!(d.keys, vec!["introdb".to_owned()]);
    db.done().await;
}

#[tokio::test]
async fn reset_one_and_all() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("reset_one_and_all").await else {
        return;
    };
    let (a, b) = (db.user().await, db.user().await);
    for user in [a, b] {
        db.existing(user, 1, "tv", &tv(&[(LANG, json!("it"))]))
            .await;
        db.set_key(user, 1, "introdb", "api_key", "eigen").await;
    }
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    let own =
        |list: Vec<reconcile::Deviation>, user: UserId| list.iter().any(|d| d.user_id == user);

    reconcile::reset(&db.pool, &KEY, Some((a, 1)))
        .await
        .unwrap();
    let list = reconcile::deviations(&db.pool, &KEY).await.unwrap();
    assert!(!own(list.clone(), a));
    assert!(own(list, b));
    let blob = db.blob(a, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    assert_eq!(
        db.key(a, 1, "introdb").await,
        Some(json!({"api_key": "ik-1"}))
    );
    let blob = db.blob(b, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("it")));

    reconcile::reset(&db.pool, &KEY, None).await.unwrap();
    let list = reconcile::deviations(&db.pool, &KEY).await.unwrap();
    assert!(!own(list.clone(), a));
    assert!(!own(list, b));
    let blob = db.blob(b, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    assert_eq!(
        db.key(b, 1, "introdb").await,
        Some(json!({"api_key": "ik-1"}))
    );

    // Reset values are booked: they follow the next standard.
    db.standards(&[("tmdb_language", Some(json!("fr")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-2")).await;
    db.run().await;
    for user in [a, b] {
        let blob = db.blob(user, 1, "tv").await.unwrap();
        assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("fr")));
        assert_eq!(
            db.key(user, 1, "introdb").await,
            Some(json!({"api_key": "ik-2"}))
        );
    }
    db.done().await;
}

#[tokio::test]
async fn second_run_writes_nothing() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("second_run_writes_nothing").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.push(user, 1, "mobile", &mobile(&[(LANG, json!("en"))]))
        .await;
    db.standards(&[
        ("tmdb_language", Some(json!("de"))),
        ("tmdb_enabled", Some(json!(true))),
    ])
    .await;
    db.standard_key("mdblist", "api_key", Some("mk-1")).await;
    db.run().await;
    let stands = (
        db.stand(user, 1, "tv").await,
        db.stand(user, 1, "mobile").await,
    );

    let again = db.run().await;
    assert_eq!(again, Report::default());
    assert_eq!(
        (
            db.stand(user, 1, "tv").await,
            db.stand(user, 1, "mobile").await
        ),
        stands
    );
    // Unsetting a standard writes nothing and resets nothing.
    db.standards(&[("tmdb_language", None)]).await;
    assert_eq!(db.run().await, Report::default());
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    db.done().await;
}

#[tokio::test]
async fn rounds_take_turns_and_read_standards_late() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("rounds_take_turns_and_read_standards_late").await else {
        return;
    };
    let user = db.user().await;
    db.profile(user, 2, "Kinder").await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;

    // A round starts while another holds the turn (e.g. Root's round while
    // the background round runs): it waits ...
    let held = reconcile::lock_rounds().await;
    let (pool, waiting) = (
        db.pool.clone(),
        tokio::spawn({
            let pool = db.pool.clone();
            async move { reconcile::run_once(&pool, &KEY).await }
        }),
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());
    // ... and reads the standards only once it has the turn: Root's change
    // made meanwhile is what it distributes, the old key does not come back.
    store::save_key(&pool, &KEY, "introdb", "api_key", Some("ik-2"))
        .await
        .unwrap();
    drop(held);
    waiting.await.unwrap().unwrap();
    for profile in [1, 2] {
        assert_eq!(
            db.key(user, profile, "introdb").await,
            Some(json!({"api_key": "ik-2"}))
        );
    }

    // Removed while a round waits: the key goes, it is not put back.
    let held = reconcile::lock_rounds().await;
    let waiting = tokio::spawn({
        let pool = db.pool.clone();
        async move { reconcile::run_once(&pool, &KEY).await }
    });
    db.standard_key("introdb", "api_key", None).await;
    drop(held);
    waiting.await.unwrap().unwrap();
    for profile in [1, 2] {
        assert_eq!(db.key(user, profile, "introdb").await, None);
    }
    db.done().await;
}

// ---------------------------------------------------------------------------
// TMDB key chain of Tivio itself (spec section 4)
// ---------------------------------------------------------------------------

/// The key chain of profile 2 with a central key, a key of profile 1 and the
/// profile's own one, step by step.
async fn chain_key(db: &Db, user: UserId) -> Option<String> {
    tivio::tmdb::profile_key(&db.pool, &KEY, user, 2)
        .await
        .unwrap()
}

#[tokio::test]
async fn profile_key_wins() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("profile_key_wins").await else {
        return;
    };
    let user = db.user().await;
    db.set_key(user, 1, "tmdb", "api_key", "primary").await;
    db.set_key(user, 2, "tmdb", "api_key", "own").await;
    db.standard_key("tmdb", "api_key", Some("central")).await;
    assert_eq!(chain_key(&db, user).await.as_deref(), Some("own"));
    db.done().await;
}

#[tokio::test]
async fn central_key_before_primary() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("central_key_before_primary").await else {
        return;
    };
    let user = db.user().await;
    db.set_key(user, 1, "tmdb", "api_key", "primary").await;
    db.standard_key("tmdb", "api_key", Some("central")).await;
    assert_eq!(chain_key(&db, user).await.as_deref(), Some("central"));
    // A central key sealed with another secret counts as absent.
    let other = [9u8; 32];
    assert_eq!(store::tmdb_key(&db.pool, &other).await.unwrap(), None);
    db.done().await;
}

#[tokio::test]
async fn primary_when_no_central() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("primary_when_no_central").await else {
        return;
    };
    let user = db.user().await;
    db.set_key(user, 1, "tmdb", "api_key", "primary").await;
    assert_eq!(chain_key(&db, user).await.as_deref(), Some("primary"));
    db.done().await;
}

#[tokio::test]
async fn env_last() {
    use tivio::net::NetPolicy;
    use tivio::tmdb::{MediaKind, TitleId, Tmdb};
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let _turn = TURN.lock().await;
    let Some(db) = setup("env_last").await else {
        return;
    };
    let user = db.user().await;
    assert_eq!(chain_key(&db, user).await, None);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/find/tt1"))
        .and(query_param("api_key", "env"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"movie_results": [{"id": 603, "title": "Umgebung"}]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let tmdb = std::sync::Arc::new(Tmdb::with_base_url(
        Some("env".to_owned()),
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ));
    let scoped = tmdb.for_profile(&db.pool, &KEY, user, 2).await;
    let id = TitleId::Imdb("tt1".to_owned());
    let meta = scoped.meta(&id, MediaKind::Movie, "de-DE").await;
    assert_eq!(meta.unwrap().title, "Umgebung");
    db.done().await;
}

// ---------------------------------------------------------------------------
// Rollout versions (migration 29, "wer zuletzt ändert, gewinnt")
// ---------------------------------------------------------------------------

#[tokio::test]
async fn standard_versions_change_only_with_the_value() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("standard_versions_change_only_with_the_value").await else {
        return;
    };
    const LANG: &str = "tmdb_language";
    const ENABLED: &str = "tmdb_enabled";
    let versions = || async { store::load(&db.pool, &KEY).await.unwrap().versions };

    db.standards(&[(LANG, Some(json!("de")))]).await;
    let first = versions().await[LANG];
    // Saved again unchanged: the version stays.
    db.standards(&[(LANG, Some(json!("de")))]).await;
    assert_eq!(versions().await[LANG], first);
    // Another value: only that one gets a new version.
    db.standards(&[(LANG, Some(json!("de"))), (ENABLED, Some(json!(true)))])
        .await;
    let now = versions().await;
    assert_eq!(now[LANG], first);
    assert!(now[ENABLED] > first);
    // Changed: a version above every earlier one.
    db.standards(&[(LANG, Some(json!("en")))]).await;
    let changed = versions().await[LANG];
    assert!(changed > now[ENABLED]);
    // Unset and set again to the same value: a new Root change.
    db.standards(&[(LANG, None)]).await;
    assert!(!versions().await.contains_key(LANG));
    db.standards(&[(LANG, Some(json!("en")))]).await;
    assert!(versions().await[LANG] > changed);
    db.done().await;
}

#[tokio::test]
async fn standard_key_versions_and_tombstone() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("standard_key_versions_and_tombstone").await else {
        return;
    };
    let load = || async { store::load(&db.pool, &KEY).await.unwrap() };

    db.standard_key("tmdb", "api_key", Some("k1")).await;
    let first = load().await.keys["tmdb"].version;
    // The same key (also with surrounding white space): same version.
    db.standard_key("tmdb", "api_key", Some(" k1 ")).await;
    assert_eq!(load().await.keys["tmdb"].version, first);
    // Saved with another secret (unreadable now), then again with the
    // right one: readable again, still the same Root change.
    store::save_key(&db.pool, &[9u8; 32], "tmdb", "api_key", Some("k1"))
        .await
        .unwrap();
    assert_eq!(load().await.keys["tmdb"].plain, None);
    db.standard_key("tmdb", "api_key", Some("k1")).await;
    let standards = load().await;
    assert_eq!(standards.keys["tmdb"].plain.as_deref(), Some("k1"));
    assert_eq!(standards.keys["tmdb"].version, first);
    // Another key: a new version.
    db.standard_key("tmdb", "api_key", Some("k2")).await;
    let second = load().await.keys["tmdb"].version;
    assert!(second > first);

    // Removed: a tombstone with its own version and the hash of the key
    // distributed last; no key, no sealed value.
    db.standard_key("tmdb", "api_key", None).await;
    let standards = load().await;
    assert!(!standards.keys.contains_key("tmdb"));
    let removed = &standards.removed_keys["tmdb"];
    assert_eq!(removed.field, "api_key");
    assert_eq!(removed.hash, tivio::integrations::decide::key_hash("k2"));
    assert!(removed.version > second);
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT sealed FROM tivio.integration_standard_keys WHERE provider = 'tmdb'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(sealed, None);
    assert_eq!(store::tmdb_key(&db.pool, &KEY).await.unwrap(), None);
    // Removed again: nothing changes.
    let tombstone = removed.version;
    db.standard_key("tmdb", "api_key", None).await;
    assert_eq!(load().await.removed_keys["tmdb"].version, tombstone);
    // Removing a key that was never set leaves no tombstone.
    db.standard_key("mdblist", "api_key", None).await;
    assert!(!load().await.removed_keys.contains_key("mdblist"));

    // The same key set again: a new Root change, no tombstone.
    db.standard_key("tmdb", "api_key", Some("k2")).await;
    let standards = load().await;
    assert!(standards.keys["tmdb"].version > tombstone);
    assert!(standards.removed_keys.is_empty());
    assert_eq!(
        store::tmdb_key(&db.pool, &KEY).await.unwrap().as_deref(),
        Some("k2")
    );
    db.done().await;
}

impl Db {
    async fn deliver(&self, user: UserId, profile: i32, platform: &str, setting: &str) {
        sqlx::query("SELECT tivio.integration_deliver($1, $2, $3, $4, 1)")
            .bind(user)
            .bind(profile)
            .bind(platform)
            .bind(setting)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// `profile/platform/setting` of every delivered row of `user`.
    async fn delivered(&self, user: UserId) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT profile_id || '/' || platform || '/' || setting_id
               FROM tivio.integration_delivered
              WHERE user_id = $1
              ORDER BY profile_id, platform, setting_id",
        )
        .bind(user)
        .fetch_all(&self.admin)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn reset_versions_for_forgets_deliveries() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("reset_versions_for_forgets_deliveries").await else {
        return;
    };
    const LANG: &str = "tmdb_language";
    const ENABLED: &str = "tmdb_enabled";
    let (a, b) = (db.user().await, db.user().await);
    db.profile(a, 2, "Zwei").await;
    for (user, profile) in [(a, 1), (a, 2), (b, 1)] {
        db.deliver(user, profile, "tv", LANG).await;
        db.deliver(user, profile, "mobile", ENABLED).await;
        db.deliver(user, profile, "keys", "tmdb").await;
    }

    // One profile, one setting (on every device).
    store::reset_versions_for(&db.pool, Some((a, 1)), Some(&[LANG.to_owned()]))
        .await
        .unwrap();
    assert_eq!(
        db.delivered(a).await,
        [
            "1/keys/tmdb".to_owned(),
            format!("1/mobile/{ENABLED}"),
            "2/keys/tmdb".to_owned(),
            format!("2/mobile/{ENABLED}"),
            format!("2/tv/{LANG}"),
        ]
    );
    // One profile, everything (values and keys).
    store::reset_versions_for(&db.pool, Some((a, 1)), None)
        .await
        .unwrap();
    assert_eq!(
        db.delivered(a).await,
        [
            "2/keys/tmdb".to_owned(),
            format!("2/mobile/{ENABLED}"),
            format!("2/tv/{LANG}"),
        ]
    );
    // Every profile, one key.
    store::reset_versions_for(&db.pool, None, Some(&["tmdb".to_owned()]))
        .await
        .unwrap();
    assert_eq!(
        db.delivered(a).await,
        [format!("2/mobile/{ENABLED}"), format!("2/tv/{LANG}")]
    );
    assert_eq!(
        db.delivered(b).await,
        [format!("1/mobile/{ENABLED}"), format!("1/tv/{LANG}")]
    );
    db.done().await;
}
