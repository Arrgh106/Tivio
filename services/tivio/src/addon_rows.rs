//! The managed add-on row of a profile in `public.addons` (spec 7.4).
//!
//! Every profile with at least one assigned source, or with the right to
//! request while Radarr or Sonarr is completely set up
//! ([`crate::db::requests`]), gets one row; while Tivio's add-on is the only
//! one ("Nur das Tivio-Add-on", `tivio.only_tivio_addon()`, migration 35)
//! every profile of every account gets it ([`ensure_all_rows`]), also
//! without sources: Tivio then delivers its infos, catalogs, search,
//! collections and subtitles, the streams simply stay empty. The row is
//! `{public_url}/addon/{key}/manifest.json` with `managed_by = 'tivio'`; the
//! apps' `sync_push_addons` leaves such rows alone. Only the key's SHA-256
//! hash is kept in `tivio.profile_addon_keys`. The key travels to the apps in
//! the row's URL, so neither keys nor these URLs may ever be logged.

use sqlx::{PgConnection, PgPool};

use crate::db::{Error, ProfileRef};

const MANAGED_BY: &str = "tivio";
const ADDON_NAME: &str = "Tivio";

fn manifest_url(public_url: &str, key: &str) -> String {
    format!(
        "{}/addon/{key}/manifest.json",
        public_url.trim_end_matches('/')
    )
}

/// Deletes every add-on row that is not Tivio's own (`managed_by` other
/// than `tivio`), of every profile of every account, inside the caller's
/// transaction; returns how many. Called when Root switches "Kataloge und
/// Suche liefern" on ("Nur das Tivio-Add-on", migration 35): from then on
/// the apps cannot add any again while the switch stays on. Locks the table
/// against app pushes first (`SHARE ROW EXCLUSIVE`; `sync_push_addons` takes
/// `ROW EXCLUSIVE` before it checks the switch), so a push running now
/// cannot bring a row back after the caller commits.
pub async fn delete_foreign_in(conn: &mut PgConnection) -> Result<u64, Error> {
    // An app push holds the table only briefly; do not hang the save behind
    // a stuck one. A timeout fails the caller's transaction
    // ([`is_lock_timeout`]); the setting ends with it.
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *conn)
        .await?;
    sqlx::query("LOCK TABLE public.addons IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SET LOCAL lock_timeout = DEFAULT")
        .execute(&mut *conn)
        .await?;
    let deleted = sqlx::query("DELETE FROM public.addons WHERE managed_by IS DISTINCT FROM $1")
        .bind(MANAGED_BY)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    Ok(deleted)
}

/// Whether `e` is [`delete_foreign_in`] giving up on the table lock
/// (`lock_not_available`, SQLSTATE 55P03).
pub fn is_lock_timeout(e: &Error) -> bool {
    match e {
        Error::Db(sqlx::Error::Database(db)) => db.code().as_deref() == Some("55P03"),
        _ => false,
    }
}

/// [`sync_profile_addon_in`] in its own transaction.
pub async fn sync_profile_addon(
    db: &PgPool,
    public_url: &str,
    p: ProfileRef,
) -> Result<Option<String>, Error> {
    let mut tx = db.begin().await?;
    let key = sync_profile_addon_in(&mut tx, public_url, p).await?;
    tx.commit().await?;
    Ok(key)
}

/// Brings the managed add-on row of `p` in line with its assignments and its
/// right to request, inside the caller's transaction. The profile needs a
/// row if it has an assignment, while Tivio's add-on is the only one
/// ([`only_tivio_in`]), or with the right to request while at least one
/// request service is complete ("needs a row" below):
/// - needs a row, but has no row or no key: new key, hash stored, row created or
///   pointed at the new key (since migration 35 a profile no longer uses
///   profile 1's add-ons, so nothing is copied from there);
/// - in both cases the managed row ends up enabled at `sort_order` 0, ahead of
///   the profile's other add-ons, which are renumbered after it;
/// - needs no row: row and key are removed.
///
/// Returns the plaintext key only when a new one was made. Whether a
/// `public.profiles` row exists does not matter.
pub async fn sync_profile_addon_in(
    conn: &mut PgConnection,
    public_url: &str,
    p: ProfileRef,
) -> Result<Option<String>, Error> {
    lock_profile(conn, p).await?;
    let assigned: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tivio.profile_sources
                         WHERE user_id = $1 AND profile_index = $2)",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .fetch_one(&mut *conn)
    .await?;
    let needs_row =
        assigned || only_tivio_in(conn).await? || may_request_with_service(conn, p).await?;
    if !needs_row {
        remove(conn, p).await?;
        return Ok(None);
    }

    // public.addons is keyed by (user_id, profile_id) alone; the managed row
    // does not need a public.profiles row (profile 1 often has none).
    let has_key: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tivio.profile_addon_keys
                         WHERE user_id = $1 AND profile_index = $2)",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .fetch_one(&mut *conn)
    .await?;
    let has_row: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.addons
                         WHERE user_id = $1 AND profile_id = $2 AND managed_by = $3)",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .bind(MANAGED_BY)
    .fetch_one(&mut *conn)
    .await?;
    if has_key && has_row {
        order_rows(conn, p).await?;
        return Ok(None);
    }
    // The plaintext of an existing key is not kept, so a missing row can only
    // be rebuilt with a fresh key.
    let (key, hash) = crate::crypto::new_addon_key();
    sqlx::query(
        "INSERT INTO tivio.profile_addon_keys (user_id, profile_index, key_hash)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id, profile_index) DO UPDATE
            SET key_hash = EXCLUDED.key_hash, rotated_at = now()",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .bind(&hash)
    .execute(&mut *conn)
    .await?;
    write_row(conn, public_url, p, &key).await?;
    order_rows(conn, p).await?;
    Ok(Some(key))
}

/// Whether Tivio's add-on is the only one now (`tivio.only_tivio_addon()`:
/// "Infos liefern" and "Kataloge und Suche liefern" both on, as the
/// caller's transaction sees them).
pub async fn only_tivio_in(conn: &mut PgConnection) -> Result<bool, Error> {
    Ok(sqlx::query_scalar("SELECT tivio.only_tivio_addon()")
        .fetch_one(&mut *conn)
        .await?)
}

/// Every profile of every account that is not deleted (profile 1 always,
/// also without a `public.profiles` row; profiles 2 to 6 with one) that
/// lacks its managed row or its key, in a fixed order.
async fn profiles_without_row(conn: &mut PgConnection) -> Result<Vec<ProfileRef>, Error> {
    let rows: Vec<(crate::db::UserId, i16)> = sqlx::query_as(
        "WITH profiles AS (
             SELECT u.id AS user_id, 1::int2 AS profile_index
               FROM auth.users u WHERE u.deleted_at IS NULL
             UNION
             SELECT p.user_id, p.profile_index::int2
               FROM public.profiles p JOIN auth.users u ON u.id = p.user_id
              WHERE u.deleted_at IS NULL AND p.profile_index BETWEEN 2 AND 6
         )
         SELECT x.user_id, x.profile_index FROM profiles x
          WHERE NOT EXISTS (SELECT 1 FROM public.addons a
                             WHERE a.user_id = x.user_id
                               AND a.profile_id = x.profile_index
                               AND a.managed_by = $1)
             OR NOT EXISTS (SELECT 1 FROM tivio.profile_addon_keys k
                             WHERE k.user_id = x.user_id
                               AND k.profile_index = x.profile_index)
          ORDER BY x.user_id, x.profile_index",
    )
    .bind(MANAGED_BY)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(user_id, profile_index)| ProfileRef {
            user_id,
            profile_index,
        })
        .collect())
}

/// While Tivio's add-on is the only one ([`only_tivio_in`]): gives every
/// profile of every account that lacks it its managed row (and key),
/// inside the caller's transaction; returns how many profiles got one.
/// Nothing while the rule is off. Called right after
/// [`delete_foreign_in`] when Root switches the catalogs on.
pub async fn ensure_all_rows_in(conn: &mut PgConnection, public_url: &str) -> Result<usize, Error> {
    if !only_tivio_in(conn).await? {
        return Ok(0);
    }
    let missing = profiles_without_row(conn).await?;
    for &p in &missing {
        sync_profile_addon_in(conn, public_url, p).await?;
    }
    Ok(missing.len())
}

/// [`ensure_all_rows_in`] for the round every minute, one transaction per
/// profile (a profile an app created since gets its row within a minute);
/// returns how many profiles got one.
pub async fn ensure_all_rows(db: &PgPool, public_url: &str) -> Result<usize, Error> {
    let mut conn = db.acquire().await?;
    if !only_tivio_in(&mut conn).await? {
        return Ok(0);
    }
    let missing = profiles_without_row(&mut conn).await?;
    drop(conn);
    for &p in &missing {
        // `sync_profile_addon_in` checks the rule again under the profile's
        // lock: switched off meanwhile, a profile without sources gets none.
        sync_profile_addon(db, public_url, p).await?;
    }
    Ok(missing.len())
}

/// Whether `p` has the right to request and at least one request service is
/// complete.
async fn may_request_with_service(conn: &mut PgConnection, p: ProfileRef) -> Result<bool, Error> {
    let may_request: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tivio.profile_request_rights
                         WHERE user_id = $1 AND profile_index = $2)",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .fetch_one(&mut *conn)
    .await?;
    Ok(may_request && crate::db::requests::any_service_complete(&mut *conn).await?)
}

/// Puts the managed row first and enabled, the other rows after it in their
/// previous order (`tivio.order_profile_addons`).
async fn order_rows(conn: &mut PgConnection, p: ProfileRef) -> Result<(), Error> {
    sqlx::query("SELECT tivio.order_profile_addons($1, $2)")
        .bind(p.user_id)
        .bind(i32::from(p.profile_index))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Replaces the add-on key of `p` and points its managed row at the new one;
/// returns the new plaintext key. `NotFound` if the profile has no key.
pub async fn rotate_profile_key(
    db: &PgPool,
    public_url: &str,
    p: ProfileRef,
) -> Result<String, Error> {
    let mut tx = db.begin().await?;
    lock_profile(&mut tx, p).await?;
    let (key, hash) = crate::crypto::new_addon_key();
    let updated = sqlx::query(
        "UPDATE tivio.profile_addon_keys SET key_hash = $3, rotated_at = now()
          WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(p.user_id)
    .bind(p.profile_index)
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    write_row(&mut tx, public_url, p, &key).await?;
    tx.commit().await?;
    Ok(key)
}

/// Serializes all add-on row changes of one profile, also for profiles
/// without a `public.profiles` row (no row to lock there).
async fn lock_profile(conn: &mut PgConnection, p: ProfileRef) -> Result<(), Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('tivio-addon:' || $1::text || ':' || $2::text, 0))")
        .bind(p.user_id)
        .bind(p.profile_index)
        .execute(conn)
        .await?;
    Ok(())
}

async fn remove(conn: &mut PgConnection, p: ProfileRef) -> Result<(), Error> {
    sqlx::query(
        "DELETE FROM public.addons WHERE user_id = $1 AND profile_id = $2 AND managed_by = $3",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .bind(MANAGED_BY)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM tivio.profile_addon_keys WHERE user_id = $1 AND profile_index = $2")
        .bind(p.user_id)
        .bind(p.profile_index)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Points the managed row of `p` at `key`, creating it if missing.
async fn write_row(
    conn: &mut PgConnection,
    public_url: &str,
    p: ProfileRef,
    key: &str,
) -> Result<(), Error> {
    let url = manifest_url(public_url, key);
    let updated = sqlx::query(
        "UPDATE public.addons SET url = $4
          WHERE user_id = $1 AND profile_id = $2 AND managed_by = $3",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .bind(MANAGED_BY)
    .bind(&url)
    .execute(&mut *conn)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            "INSERT INTO public.addons
                 (user_id, profile_id, url, name, enabled, sort_order, managed_by)
             VALUES ($1, $2, $4, $5, true, 0, $3)",
        )
        .bind(p.user_id)
        .bind(i32::from(p.profile_index))
        .bind(MANAGED_BY)
        .bind(&url)
        .bind(ADDON_NAME)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
