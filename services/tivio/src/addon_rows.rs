//! The managed add-on row of a profile in `public.addons` (spec 7.4).
//!
//! Every profile with at least one assigned source, or with the right to
//! request while Radarr or Sonarr is completely set up
//! ([`crate::db::requests`]), gets one row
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
    sqlx::query("LOCK TABLE public.addons IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *conn)
        .await?;
    let deleted = sqlx::query("DELETE FROM public.addons WHERE managed_by IS DISTINCT FROM $1")
        .bind(MANAGED_BY)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    Ok(deleted)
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
/// row if it has an assignment, or the right to request while at least one
/// request service is complete ("needs a row" below):
/// - needs a row, but has no row or no key: new key, hash stored, row created or
///   pointed at the new key; a profile that used profile 1's add-ons
///   (`uses_primary_addons`) first gets a copy of profile 1's unmanaged
///   add-ons and the switch turned off;
/// - in both cases the managed row ends up enabled at `sort_order` 0, ahead of
///   the profile's other add-ons, which are renumbered after it;
/// - needs no row: row and key are removed.
///
/// Returns the plaintext key only when a new one was made. Whether a
/// `public.profiles` row exists does not matter, except for the copy step.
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
    let needs_row = assigned || may_request_with_service(conn, p).await?;
    if !needs_row {
        remove(conn, p).await?;
        return Ok(None);
    }

    // public.addons is keyed by (user_id, profile_id) alone; the managed row
    // does not need a public.profiles row (profile 1 often has none).
    let uses_primary: Option<bool> = sqlx::query_scalar(
        "SELECT uses_primary_addons FROM public.profiles
          WHERE user_id = $1 AND profile_index = $2 FOR UPDATE",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .fetch_optional(&mut *conn)
    .await?;
    if uses_primary == Some(true) && p.profile_index > 1 {
        copy_primary_addons(conn, p).await?;
    }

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

/// Copies profile 1's unmanaged add-ons (URL, name, state, order) into `p`
/// and turns `uses_primary_addons` off.
async fn copy_primary_addons(conn: &mut PgConnection, p: ProfileRef) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO public.addons (user_id, profile_id, url, name, enabled, sort_order)
         SELECT user_id, $2, url, name, enabled, sort_order FROM public.addons
          WHERE user_id = $1 AND profile_id = 1 AND managed_by IS NULL
          ORDER BY sort_order
         ON CONFLICT DO NOTHING",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE public.profiles SET uses_primary_addons = false
          WHERE user_id = $1 AND profile_index = $2",
    )
    .bind(p.user_id)
    .bind(i32::from(p.profile_index))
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
