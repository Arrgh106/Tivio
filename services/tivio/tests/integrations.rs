//! The reconciler of the central integrations against the test database:
//! Root's changes reach every profile of every account once; whatever an app
//! changes afterwards stays until Root changes that value again (spec „Wer
//! zuletzt ändert, gewinnt“, 2026-12-05).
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
             VALUES ($1, $2, $3, jsonb_build_object($4::text, $5::text))
             ON CONFLICT (user_id, profile_id, provider)
             DO UPDATE SET credential_json = excluded.credential_json",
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

    /// The app of `user` sets `path` in its current device state to
    /// `value` and pushes it (unguarded, like the apps).
    async fn app_sets(
        &self,
        user: UserId,
        profile: i32,
        platform: Platform,
        path: &str,
        value: Value,
    ) {
        let mut blob = self
            .blob(user, profile, platform.rpc_name())
            .await
            .expect("device state");
        let field = platform.schema().field(path).expect("known path");
        schema::write(platform.schema(), &mut blob, path, &field.blob_type, value);
        self.push(user, profile, platform.rpc_name(), &blob).await;
    }

    /// The app removes the profile's key of `provider`.
    async fn app_removes_key(&self, user: UserId, profile: i32, provider: &str) {
        sqlx::query(
            "DELETE FROM public.provider_credentials
              WHERE user_id = $1 AND profile_id = $2 AND provider = $3",
        )
        .bind(user)
        .bind(profile)
        .bind(provider)
        .execute(&self.admin)
        .await
        .unwrap();
    }

    /// From now on the TV app of `user` writes (AMOLED on) while a round
    /// runs, right after the round marked the mobile state as seen: the
    /// round read the TV state before, so writing it is a conflict.
    async fn tv_app_writes_during_round(&self, user: UserId) {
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
        .execute(&self.admin)
        .await
        .unwrap();
        sqlx::query(&format!(
            "CREATE TRIGGER test_integration_tv_push AFTER INSERT ON tivio.integration_seen
                 FOR EACH ROW WHEN (NEW.user_id = '{user}' AND NEW.platform = 'mobile')
                 EXECUTE FUNCTION public.test_integration_tv_push()"
        ))
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn tv_app_done(&self) {
        sqlx::query("DROP TRIGGER test_integration_tv_push ON tivio.integration_seen")
            .execute(&self.admin)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION public.test_integration_tv_push()")
            .execute(&self.admin)
            .await
            .unwrap();
    }

    /// From now on remembering a delivery to `platform` of `user` fails
    /// (after the key or device state was written in the same round).
    async fn deliver_fails(&self, user: UserId, platform: &str) {
        sqlx::query(
            "CREATE OR REPLACE FUNCTION public.test_integration_refuse_deliver() RETURNS trigger
                 LANGUAGE plpgsql AS $$
             BEGIN
                 RAISE EXCEPTION 'test: deliver refused' USING ERRCODE = 'P0001';
             END $$",
        )
        .execute(&self.admin)
        .await
        .unwrap();
        sqlx::query(&format!(
            "CREATE TRIGGER test_integration_refuse_deliver BEFORE INSERT OR UPDATE ON tivio.integration_delivered
                 FOR EACH ROW WHEN (NEW.user_id = '{user}' AND NEW.platform = '{platform}')
                 EXECUTE FUNCTION public.test_integration_refuse_deliver()"
        ))
        .execute(&self.admin)
        .await
        .unwrap();
    }

    async fn deliver_works(&self) {
        sqlx::query("DROP TRIGGER test_integration_refuse_deliver ON tivio.integration_delivered")
            .execute(&self.admin)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION public.test_integration_refuse_deliver()")
            .execute(&self.admin)
            .await
            .unwrap();
    }

    /// Whether Tivio has marked the device state as seen.
    async fn seen(&self, user: UserId, profile: i32, platform: &str) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM tivio.integration_seen
                             WHERE user_id = $1 AND profile_id = $2 AND platform = $3)",
        )
        .bind(user)
        .bind(profile)
        .bind(platform)
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    /// The rollout version of the standard value `setting`.
    async fn version(&self, setting: &str) -> i64 {
        store::load(&self.pool, &KEY).await.unwrap().values[setting].version
    }

    /// The version delivered to a device state (`tv`, `mobile`) or the
    /// keys (`keys`) of a profile; `None`: nothing delivered.
    async fn delivered_version(
        &self,
        user: UserId,
        profile: i32,
        platform: &str,
        setting: &str,
    ) -> Option<i64> {
        sqlx::query_scalar(
            "SELECT version FROM tivio.integration_delivered
              WHERE user_id = $1 AND profile_id = $2 AND platform = $3 AND setting_id = $4",
        )
        .bind(user)
        .bind(profile)
        .bind(platform)
        .bind(setting)
        .fetch_optional(&self.admin)
        .await
        .unwrap()
    }

    /// How often Tivio wrote a device state (its audit entries).
    async fn tivio_writes(&self, user: UserId, profile: i32, platform: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM public.sync_push_audit_logs
              WHERE user_id = $1 AND profile_id = $2 AND platform = $3
                AND metadata->>'writer' = 'tivio_integrations'",
        )
        .bind(user)
        .bind(profile)
        .bind(platform)
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    /// The deviations of `user`'s profiles: (profile, settings, keys).
    async fn deviations_of(&self, user: UserId) -> Vec<(i16, Vec<String>, Vec<String>)> {
        reconcile::deviations(&self.pool, &KEY)
            .await
            .unwrap()
            .into_iter()
            .filter(|d| d.user_id == user)
            .map(|d| (d.profile_id, d.settings, d.keys))
            .collect()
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

const ENABLED: &str = "tmdb_settings.tmdb_enabled";

/// Review focus 1: the app changes a delivered value or key; later rounds
/// write nothing back, until Root changes that value again (Root last).
#[tokio::test]
async fn app_change_after_delivery_stays() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("app_change_after_delivery_stays").await else {
        return;
    };
    let user = db.user().await;
    db.push(
        user,
        1,
        "tv",
        &tv(&[(LANG, json!("en")), (ENABLED, json!(false))]),
    )
    .await;
    db.standards(&[
        ("tmdb_language", Some(json!("de"))),
        ("tmdb_enabled", Some(json!(true))),
    ])
    .await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(true)));

    // The family member picks another language, switches TMDB off (the
    // app's default) and enters an own key.
    db.app_sets(user, 1, Platform::Tv, LANG, json!("it")).await;
    db.app_sets(user, 1, Platform::Tv, ENABLED, json!(false))
        .await;
    db.set_key(user, 1, "introdb", "api_key", "eigen").await;
    let stand = db.stand(user, 1, "tv").await;
    // Nothing changes in the device state, the key stays.
    async fn unchanged(db: &Db, user: UserId, stand: &str) {
        let blob = db.blob(user, 1, "tv").await.unwrap();
        assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("it")));
        assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(false)));
        assert_eq!(db.stand(user, 1, "tv").await, stand);
        assert_eq!(
            db.key(user, 1, "introdb").await,
            Some(json!({"api_key": "eigen"}))
        );
    }
    db.run().await;
    db.run().await;
    unchanged(&db, user, &stand).await;
    // Root saves again without changing anything: still nothing.
    db.standards(&[
        ("tmdb_language", Some(json!("de"))),
        ("tmdb_enabled", Some(json!(true))),
    ])
    .await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    unchanged(&db, user, &stand).await;
    assert_eq!(
        db.deviations_of(user).await,
        [(
            1,
            vec!["tmdb_enabled".to_owned(), "tmdb_language".to_owned()],
            vec!["introdb".to_owned()]
        )]
    );

    // Root changes the language: a newer Root change, it overwrites; TMDB
    // stays off and the own key stays.
    db.standards(&[("tmdb_language", Some(json!("fr")))]).await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("fr")));
    assert_eq!(value_at(Platform::Tv, &blob, ENABLED), Some(json!(false)));
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "eigen"}))
    );
    // Root changes the key: it replaces the own one.
    db.standard_key("introdb", "api_key", Some("ik-2")).await;
    db.run().await;
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "ik-2"}))
    );
    db.done().await;
}

#[tokio::test]
async fn every_root_change_is_delivered() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("every_root_change_is_delivered").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    // A, B, A again, then C: each reaches the device, also after the app
    // changed the value in between.
    for lang in ["de", "fr", "de", "it"] {
        db.standards(&[("tmdb_language", Some(json!(lang)))]).await;
        db.run().await;
        let blob = db.blob(user, 1, "tv").await.unwrap();
        assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!(lang)));
        db.app_sets(user, 1, Platform::Tv, LANG, json!("en")).await;
    }
    db.done().await;
}

/// Review focus 2: a Root change not written because of a conflict is
/// delivered in the next round; a later app change then stays.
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
    db.tv_app_writes_during_round(user).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;

    let first = db.run().await;
    db.tv_app_done().await;
    assert_eq!(first.conflicts, 1, "{first:?}");
    let tv_blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &tv_blob, LANG), Some(json!("en")));
    assert_eq!(value_at(Platform::Tv, &tv_blob, AMOLED), Some(json!(true)));
    let mobile_blob = db.blob(user, 1, "mobile").await.unwrap();
    assert_eq!(
        value_at(Platform::Mobile, &mobile_blob, LANG),
        Some(json!("de"))
    );
    // Nothing is remembered for the state not written.
    assert_eq!(
        db.delivered_version(user, 1, "tv", "tmdb_language").await,
        None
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
    assert_eq!(
        db.delivered_version(user, 1, "tv", "tmdb_language").await,
        Some(db.version("tmdb_language").await)
    );

    // Delivered: the app changes it afterwards, it stays.
    db.app_sets(user, 1, Platform::Tv, LANG, json!("it")).await;
    db.run().await;
    let tv_blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &tv_blob, LANG), Some(json!("it")));
    db.done().await;
}

/// A key or device state and what is remembered about it are one
/// transaction: when remembering fails after the write, neither stays and
/// the next round delivers again.
#[tokio::test]
async fn failure_after_write_leaves_nothing() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("failure_after_write_leaves_nothing").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("mdblist", "api_key", Some("mk-1")).await;

    // Remembering the key fails: the key is not stored either.
    db.deliver_fails(user, "keys").await;
    let failed = reconcile::run_once(&db.pool, &KEY).await;
    db.deliver_works().await;
    assert!(failed.is_err());
    assert_eq!(db.key(user, 1, "mdblist").await, None);
    assert_eq!(db.delivered_version(user, 1, "keys", "mdblist").await, None);

    // Remembering the device state fails: it is not written, not seen.
    db.deliver_fails(user, "tv").await;
    let failed = reconcile::run_once(&db.pool, &KEY).await;
    db.deliver_works().await;
    assert!(failed.is_err());
    assert_eq!(
        db.key(user, 1, "mdblist").await,
        Some(json!({"api_key": "mk-1"}))
    );
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("en")));
    assert_eq!(db.tivio_writes(user, 1, "tv").await, 0);
    assert_eq!(
        db.delivered_version(user, 1, "tv", "tmdb_language").await,
        None
    );
    assert!(!db.seen(user, 1, "tv").await);

    // Next round without the failure: delivered.
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    assert_eq!(db.tivio_writes(user, 1, "tv").await, 1);
    assert_eq!(
        db.delivered_version(user, 1, "tv", "tmdb_language").await,
        Some(db.version("tmdb_language").await)
    );
    assert!(db.seen(user, 1, "tv").await);
    db.done().await;
}

/// Review focus 3: Root changes A → B before A reached a device (conflict):
/// the device gets B only, never A.
#[tokio::test]
async fn newer_root_change_replaces_undelivered_one() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("newer_root_change_replaces_undelivered_one").await else {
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
    db.tv_app_writes_during_round(user).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    let first = db.run().await;
    db.tv_app_done().await;
    assert_eq!(first.conflicts, 1, "{first:?}");
    assert_eq!(db.tivio_writes(user, 1, "tv").await, 0);

    db.standards(&[("tmdb_language", Some(json!("fr")))]).await;
    db.run().await;
    let tv_blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &tv_blob, LANG), Some(json!("fr")));
    // One write of Tivio there: B, never A.
    assert_eq!(db.tivio_writes(user, 1, "tv").await, 1);
    assert_eq!(
        db.delivered_version(user, 1, "tv", "tmdb_language").await,
        Some(db.version("tmdb_language").await)
    );
    let mobile_blob = db.blob(user, 1, "mobile").await.unwrap();
    assert_eq!(
        value_at(Platform::Mobile, &mobile_blob, LANG),
        Some(json!("fr"))
    );
    db.done().await;
}

/// Review focus 4: a profile or device state appearing after Root saved
/// gets the current standards exactly once.
#[tokio::test]
async fn new_profile_and_device_get_current_state_once() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("new_profile_and_device_get_current_state_once").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "mobile", &mobile(&[(LANG, json!("en"))]))
        .await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    let mobile_stand = db.stand(user, 1, "mobile").await;

    // Later: a new profile, and the TV app of profile 1 starts for the
    // first time; both with the apps' own defaults.
    db.profile(user, 2, "Neu").await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.push(user, 2, "tv", &tv(&[(LANG, json!("it"))])).await;
    let report = db.run().await;
    assert!(report.written >= 2, "{report:?}");
    assert!(report.keys_put >= 1, "{report:?}");
    for profile in [1, 2] {
        let blob = db.blob(user, profile, "tv").await.unwrap();
        assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    }
    assert_eq!(
        db.key(user, 2, "introdb").await,
        Some(json!({"api_key": "ik-1"}))
    );
    assert_eq!(db.stand(user, 1, "mobile").await, mobile_stand);

    // Once: the apps change the values, remove or replace the keys; nothing
    // comes back.
    db.app_sets(user, 1, Platform::Tv, LANG, json!("en")).await;
    db.app_sets(user, 2, Platform::Tv, LANG, json!("it")).await;
    db.app_removes_key(user, 1, "introdb").await;
    db.set_key(user, 2, "introdb", "api_key", "eigen").await;
    db.run().await;
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("en")));
    let blob = db.blob(user, 2, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("it")));
    assert_eq!(db.key(user, 1, "introdb").await, None);
    assert_eq!(
        db.key(user, 2, "introdb").await,
        Some(json!({"api_key": "eigen"}))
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
async fn root_removes_key_deletes_only_distributed() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("root_removes_key_deletes_only_distributed").await else {
        return;
    };
    let user = db.user().await;
    db.profile(user, 2, "Eigen").await;
    db.profile(user, 3, "Ohne").await;
    // An own key from before is replaced: Root saved last.
    db.set_key(user, 2, "introdb", "api_key", "alt").await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    db.standard_key("introdb", "api_key", Some("ik-2")).await;
    db.run().await;
    for profile in [1, 2, 3] {
        assert_eq!(
            db.key(user, profile, "introdb").await,
            Some(json!({"api_key": "ik-2"}))
        );
    }
    // Afterwards profile 2 enters its own key, profile 3 removes it.
    db.set_key(user, 2, "introdb", "api_key", "eigen").await;
    db.app_removes_key(user, 3, "introdb").await;

    db.standard_key("introdb", "api_key", None).await;
    let report = db.run().await;
    assert!(report.keys_deleted >= 1, "{report:?}");
    assert_eq!(db.key(user, 1, "introdb").await, None);
    assert_eq!(
        db.key(user, 2, "introdb").await,
        Some(json!({"api_key": "eigen"}))
    );
    assert_eq!(db.key(user, 3, "introdb").await, None);
    let tombstone = store::load(&db.pool, &KEY).await.unwrap().removed_keys["introdb"].version;
    for profile in [1, 2, 3] {
        assert_eq!(
            db.delivered_version(user, profile, "keys", "introdb").await,
            Some(tombstone)
        );
    }
    // Delivered once: the app enters the removed key again, it stays.
    db.set_key(user, 1, "introdb", "api_key", "ik-2").await;
    db.run().await;
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "ik-2"}))
    );
    db.done().await;
}

#[tokio::test]
async fn reset_keeps_key_root_removed() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("reset_keeps_key_root_removed").await else {
        return;
    };
    let user = db.user().await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    db.standard_key("introdb", "api_key", None).await;
    db.run().await;
    assert_eq!(db.key(user, 1, "introdb").await, None);
    // The profile enters the removed key again on purpose, and changes the
    // language.
    db.set_key(user, 1, "introdb", "api_key", "ik-1").await;
    db.app_sets(user, 1, Platform::Tv, LANG, json!("it")).await;

    // Resetting puts the standards back, but a removed key is no standard:
    // it is not removed a second time.
    reconcile::reset(&db.pool, &KEY, Some((user, 1)))
        .await
        .unwrap();
    let blob = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &blob, LANG), Some(json!("de")));
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "ik-1"}))
    );
    reconcile::reset(&db.pool, &KEY, None).await.unwrap();
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "ik-1"}))
    );
    db.done().await;
}

#[tokio::test]
async fn unreadable_standard_key_is_not_delivered() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("unreadable_standard_key_is_not_delivered").await else {
        return;
    };
    let user = db.user().await;
    // Sealed with another secret (TIVIO_SECRET_KEY changed since).
    store::save_key(&db.pool, &[9u8; 32], "introdb", "api_key", Some("ik-1"))
        .await
        .unwrap();
    db.run().await;
    assert_eq!(db.key(user, 1, "introdb").await, None);
    assert_eq!(db.delivered_version(user, 1, "keys", "introdb").await, None);
    // Saved again with the right secret: the same Root change, now delivered.
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    assert_eq!(
        db.key(user, 1, "introdb").await,
        Some(json!({"api_key": "ik-1"}))
    );
    db.done().await;
}

#[tokio::test]
async fn mirrored_key_stays_in_device_state() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("mirrored_key_stays_in_device_state").await else {
        return;
    };
    let user = db.user().await;
    // An older app mirrors its own MDBList key in the device state and has
    // no credential row.
    let mut blob = tv(&[(LANG, json!("en"))]);
    blob["features"]["mdblist_settings"] =
        json!({"mdblist_api_key": {"type": "string", "value": "eigen-mk"}});
    db.push(user, 1, "tv", &blob).await;
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("mdblist", "api_key", Some("mk-1")).await;

    db.run().await;
    // Root's key goes into the credential row; the mirrored copy is left
    // exactly as it was.
    assert_eq!(
        db.key(user, 1, "mdblist").await,
        Some(json!({"api_key": "mk-1"}))
    );
    let written = db.blob(user, 1, "tv").await.unwrap();
    assert_eq!(value_at(Platform::Tv, &written, LANG), Some(json!("de")));
    assert_eq!(
        written["features"]["mdblist_settings"],
        blob["features"]["mdblist_settings"]
    );
    assert_eq!(db.deviations_of(user).await, []);
    db.done().await;
}

#[tokio::test]
async fn deviations_lists_values_differing_now() {
    let _turn = TURN.lock().await;
    let Some(db) = setup("deviations_lists_values_differing_now").await else {
        return;
    };
    let user = db.user().await;
    db.profile(user, 2, "Kinder").await;
    db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.push(user, 1, "mobile", &mobile(&[(LANG, json!("en"))]))
        .await;
    db.push(user, 2, "tv", &tv(&[(LANG, json!("en"))])).await;
    db.standards(&[
        ("tmdb_language", Some(json!("de"))),
        ("tmdb_enabled", Some(json!(true))),
    ])
    .await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    assert_eq!(db.deviations_of(user).await, []);

    // Profile 1 changes its language on both devices and enters an own
    // key; profile 2 removes its key.
    db.app_sets(user, 1, Platform::Tv, LANG, json!("it")).await;
    db.app_sets(user, 1, Platform::Mobile, LANG, json!("it"))
        .await;
    db.set_key(user, 1, "introdb", "api_key", "eigen").await;
    db.app_removes_key(user, 2, "introdb").await;
    let list: Vec<_> = reconcile::deviations(&db.pool, &KEY)
        .await
        .unwrap()
        .into_iter()
        .filter(|d| d.user_id == user)
        .collect();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0].profile_id, 1);
    assert!(list[0].email.starts_with("test-"));
    assert_eq!(list[0].settings, vec!["tmdb_language".to_owned()]);
    assert_eq!(list[0].keys, vec!["introdb".to_owned()]);
    assert_eq!(list[1].profile_id, 2);
    assert_eq!(list[1].profile_name, "Kinder");
    assert!(list[1].settings.is_empty());
    assert_eq!(list[1].keys, vec!["introdb".to_owned()]);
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
        db.push(user, 1, "tv", &tv(&[(LANG, json!("en"))])).await;
    }
    db.standards(&[("tmdb_language", Some(json!("de")))]).await;
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.run().await;
    // Both change language and key in the app afterwards.
    for user in [a, b] {
        db.app_sets(user, 1, Platform::Tv, LANG, json!("it")).await;
        db.set_key(user, 1, "introdb", "api_key", "eigen").await;
    }
    db.run().await;
    let own =
        |list: Vec<reconcile::Deviation>, user: UserId| list.iter().any(|d| d.user_id == user);
    let list = reconcile::deviations(&db.pool, &KEY).await.unwrap();
    assert!(own(list.clone(), a));
    assert!(own(list, b));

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
    // Reset is delivered once too: the next round writes nothing.
    let stand = db.stand(b, 1, "tv").await;
    db.run().await;
    assert_eq!(db.stand(b, 1, "tv").await, stand);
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
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.standard_key("introdb", "api_key", None).await;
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
    let versions = || async {
        store::load(&db.pool, &KEY)
            .await
            .unwrap()
            .values
            .into_iter()
            .map(|(id, standard)| (id, standard.version))
            .collect::<std::collections::BTreeMap<_, _>>()
    };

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
    // A key Root removed (tombstone): never reset.
    db.standard_key("introdb", "api_key", Some("ik-1")).await;
    db.standard_key("introdb", "api_key", None).await;
    let (a, b) = (db.user().await, db.user().await);
    db.profile(a, 2, "Zwei").await;
    for (user, profile) in [(a, 1), (a, 2), (b, 1)] {
        db.deliver(user, profile, "tv", LANG).await;
        db.deliver(user, profile, "mobile", ENABLED).await;
        db.deliver(user, profile, "keys", "tmdb").await;
        db.deliver(user, profile, "keys", "introdb").await;
    }

    // One profile, one setting (on every device); keys untouched.
    store::reset_versions_for(&db.pool, Some((a, 1)), Some(&[LANG.to_owned()]), Some(&[]))
        .await
        .unwrap();
    assert_eq!(
        db.delivered(a).await,
        [
            "1/keys/introdb".to_owned(),
            "1/keys/tmdb".to_owned(),
            format!("1/mobile/{ENABLED}"),
            "2/keys/introdb".to_owned(),
            "2/keys/tmdb".to_owned(),
            format!("2/mobile/{ENABLED}"),
            format!("2/tv/{LANG}"),
        ]
    );
    // One profile, everything (values and keys, not the removed key).
    store::reset_versions_for(&db.pool, Some((a, 1)), None, None)
        .await
        .unwrap();
    assert_eq!(
        db.delivered(a).await,
        [
            "1/keys/introdb".to_owned(),
            "2/keys/introdb".to_owned(),
            "2/keys/tmdb".to_owned(),
            format!("2/mobile/{ENABLED}"),
            format!("2/tv/{LANG}"),
        ]
    );
    // Every profile, one key (named explicitly, the removed one too); no
    // settings.
    store::reset_versions_for(
        &db.pool,
        None,
        Some(&[]),
        Some(&["tmdb".to_owned(), "introdb".to_owned()]),
    )
    .await
    .unwrap();
    assert_eq!(
        db.delivered(a).await,
        [
            "1/keys/introdb".to_owned(),
            "2/keys/introdb".to_owned(),
            format!("2/mobile/{ENABLED}"),
            format!("2/tv/{LANG}"),
        ]
    );
    assert_eq!(
        db.delivered(b).await,
        [
            "1/keys/introdb".to_owned(),
            format!("1/mobile/{ENABLED}"),
            format!("1/tv/{LANG}"),
        ]
    );
    db.done().await;
}
