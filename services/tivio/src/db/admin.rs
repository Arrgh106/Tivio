//! Super-admin data: the account list, account metadata, admin rights, the
//! overview of all sources and the audit log.
//!
//! Account changes that also happen in GoTrue (create, ban, delete) keep
//! their database part and its audit entry in one transaction of the caller,
//! see `web::admin`. None of these functions ever reads a credential.

use sqlx::{PgConnection, PgPool};

use super::{
    Actor, Error, ProfileRef, SourceStatus, SourceType, UserId, account_label, audit, profile_refs,
    sync_addon_rows,
};

/// Audit target of an account: `account:{user_id}`.
pub fn account_audit_target(user: UserId) -> String {
    format!("account:{user}")
}

/// Appends an audit entry like [`audit`] and returns its id, so the caller
/// can mark it with [`mark_audit_failed`] when the change it announces does
/// not happen (an account deletion in GoTrue that fails after the entry).
pub async fn audit_returning_id(
    conn: &mut PgConnection,
    actor: &Actor,
    action: &str,
    target: &str,
    details: serde_json::Value,
) -> Result<i64, Error> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tivio.audit_log (actor_user_id, action, target, details)
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(actor.user_id)
    .bind(action)
    .bind(target)
    .bind(details)
    .fetch_one(conn)
    .await?)
}

/// Adds `"failed": true` to the details of audit entry `id`.
pub async fn mark_audit_failed(conn: &mut PgConnection, id: i64) -> Result<(), Error> {
    sqlx::query(
        "UPDATE tivio.audit_log SET details = details || '{\"failed\": true}'::jsonb
          WHERE id = $1",
    )
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// An account in the admin list.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AccountRow {
    pub user_id: UserId,
    /// Trimmed display name, `None` when unset or blank.
    pub display_name: Option<String>,
    /// Full address (admins see it, R35); empty when the account has none.
    pub email: String,
    /// Profile 1 always counts, like in the profile pages.
    pub profiles: i64,
    /// Sources the account owns.
    pub sources: i64,
    /// Banned in GoTrue or disabled in Tivio.
    pub banned: bool,
    pub is_admin: bool,
    /// Milliseconds since the epoch; `None` when GoTrue has no date. Shown
    /// in the configured zone (see [`crate::time`]).
    pub created_ms: Option<i64>,
}

/// Every account that is not deleted, by name (display name, else e-mail).
pub async fn admin_accounts(db: &PgPool) -> Result<Vec<AccountRow>, Error> {
    Ok(sqlx::query_as(
        "SELECT u.id AS user_id,
                nullif(btrim(m.display_name), '') AS display_name,
                coalesce(u.email::text, '') AS email,
                1 + (SELECT count(*) FROM public.profiles p
                      WHERE p.user_id = u.id AND p.profile_index BETWEEN 2 AND 6) AS profiles,
                (SELECT count(*) FROM tivio.sources s WHERE s.owner_user_id = u.id) AS sources,
                coalesce(u.banned_until > now(), false) OR m.disabled_at IS NOT NULL AS banned,
                EXISTS (SELECT 1 FROM tivio.instance_admins a WHERE a.user_id = u.id) AS is_admin,
                (extract(epoch FROM u.created_at) * 1000)::bigint AS created_ms
           FROM auth.users u
           LEFT JOIN tivio.accounts_meta m ON m.user_id = u.id
          WHERE u.deleted_at IS NULL
          ORDER BY lower(coalesce(nullif(btrim(m.display_name), ''), u.email::text, '')), u.id",
    )
    .fetch_all(db)
    .await?)
}

/// One account an admin action is about; `None` when it does not exist or
/// is deleted.
pub async fn admin_account(db: &PgPool, user: UserId) -> Result<Option<AccountRow>, Error> {
    Ok(sqlx::query_as(
        "SELECT u.id AS user_id,
                nullif(btrim(m.display_name), '') AS display_name,
                coalesce(u.email::text, '') AS email,
                0::int8 AS profiles,
                0::int8 AS sources,
                coalesce(u.banned_until > now(), false) OR m.disabled_at IS NOT NULL AS banned,
                EXISTS (SELECT 1 FROM tivio.instance_admins a WHERE a.user_id = u.id) AS is_admin,
                NULL::int8 AS created_ms
           FROM auth.users u
           LEFT JOIN tivio.accounts_meta m ON m.user_id = u.id
          WHERE u.id = $1 AND u.deleted_at IS NULL",
    )
    .bind(user)
    .fetch_optional(db)
    .await?)
}

/// Stores the metadata of an account GoTrue just created, with its audit
/// entry, inside the caller's transaction.
pub async fn create_account_meta_in(
    conn: &mut PgConnection,
    actor: &Actor,
    user: UserId,
    email: &str,
    display_name: &str,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO tivio.accounts_meta (user_id, display_name, created_by)
         VALUES ($1, $2, $3)
         ON CONFLICT (user_id) DO UPDATE
            SET display_name = excluded.display_name, created_by = excluded.created_by",
    )
    .bind(user)
    .bind(display_name)
    .bind(actor.user_id)
    .execute(&mut *conn)
    .await?;
    audit(
        &mut *conn,
        actor,
        "account.create",
        &account_audit_target(user),
        serde_json::json!({ "email": email, "display_name": display_name }),
    )
    .await
}

/// Sets or clears `accounts_meta.disabled_at`, with its audit entry
/// (`account.ban` / `account.unban`), inside the caller's transaction.
pub async fn set_account_disabled_in(
    conn: &mut PgConnection,
    actor: &Actor,
    user: UserId,
    disabled: bool,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO tivio.accounts_meta (user_id, disabled_at)
         VALUES ($1, CASE WHEN $2 THEN now() END)
         ON CONFLICT (user_id) DO UPDATE
            SET disabled_at = CASE WHEN $2 THEN coalesce(tivio.accounts_meta.disabled_at, now()) END",
    )
    .bind(user)
    .bind(disabled)
    .execute(&mut *conn)
    .await?;
    let action = if disabled {
        "account.ban"
    } else {
        "account.unban"
    };
    audit(
        &mut *conn,
        actor,
        action,
        &account_audit_target(user),
        serde_json::json!({}),
    )
    .await
}

/// `Err(LastAdmin)` when `target` is an admin and no other usable admin
/// (not deleted, banned or disabled) exists.
///
/// Takes no locks: account deletion runs it while GoTrue removes the account,
/// whose cascade would wait for them. Callers serialise admin changes
/// themselves (`web::admin` holds one lock for all of them; revoking also
/// locks the admin rows, see [`revoke_admin_in`]).
pub async fn ensure_other_admin(conn: &mut PgConnection, target: UserId) -> Result<(), Error> {
    let (is_admin, others): (bool, i64) = sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM tivio.instance_admins WHERE user_id = $1),
                (SELECT count(*)
                   FROM tivio.instance_admins a
                   JOIN auth.users u ON u.id = a.user_id
                   LEFT JOIN tivio.accounts_meta m ON m.user_id = a.user_id
                  WHERE a.user_id <> $1
                    AND u.deleted_at IS NULL
                    AND (u.banned_until IS NULL OR u.banned_until <= now())
                    AND m.disabled_at IS NULL)",
    )
    .bind(target)
    .fetch_one(conn)
    .await?;
    if is_admin && others == 0 {
        Err(Error::LastAdmin)
    } else {
        Ok(())
    }
}

/// Makes `target` an admin; `false` when it already was. Audits `admin.grant`.
///
/// Sources of an admin are always accepted: its private, submitted and
/// rejected sources become accepted in the same transaction, each audited
/// as `source.accept` (reason `owner_admin`).
pub async fn grant_admin_in(
    conn: &mut PgConnection,
    actor: &Actor,
    target: UserId,
) -> Result<bool, Error> {
    let inserted = sqlx::query(
        "INSERT INTO tivio.instance_admins (user_id, granted_by) VALUES ($1, $2)
         ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(target)
    .bind(actor.user_id)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0;
    if inserted {
        audit(
            &mut *conn,
            actor,
            "admin.grant",
            &account_audit_target(target),
            serde_json::json!({}),
        )
        .await?;
        let accepted: Vec<(uuid::Uuid, String, SourceStatus)> = sqlx::query_as(
            "WITH old AS (
                 SELECT id, status FROM tivio.sources
                  WHERE owner_user_id = $1 AND status <> 'accepted'
                  ORDER BY id
                  FOR UPDATE
             )
             UPDATE tivio.sources s SET status = 'accepted', updated_at = now()
               FROM old WHERE s.id = old.id
             RETURNING s.id, s.name, old.status",
        )
        .bind(target)
        .fetch_all(&mut *conn)
        .await?;
        for (id, name, from) in accepted {
            audit(
                &mut *conn,
                actor,
                "source.accept",
                &format!("source:{id}"),
                serde_json::json!({ "name": name, "from": from, "reason": "owner_admin" }),
            )
            .await?;
        }
    }
    Ok(inserted)
}

/// How many sources wait for an admin's decision (admins only).
pub async fn submitted_count(db: &PgPool, actor: &Actor) -> Result<i64, Error> {
    if !actor.is_admin {
        return Err(Error::Forbidden);
    }
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE status = 'submitted'")
            .fetch_one(db)
            .await?,
    )
}

/// Takes the admin right from `target`; `false` when it had none,
/// `Err(LastAdmin)` when it is the last usable admin. Locks all admin rows,
/// so two admins cannot revoke each other at once. Audits `admin.revoke`.
pub async fn revoke_admin_in(
    conn: &mut PgConnection,
    actor: &Actor,
    target: UserId,
) -> Result<bool, Error> {
    let admins: Vec<UserId> =
        sqlx::query_scalar("SELECT user_id FROM tivio.instance_admins ORDER BY user_id FOR UPDATE")
            .fetch_all(&mut *conn)
            .await?;
    if !admins.contains(&target) {
        return Ok(false);
    }
    ensure_other_admin(&mut *conn, target).await?;
    sqlx::query("DELETE FROM tivio.instance_admins WHERE user_id = $1")
        .bind(target)
        .execute(&mut *conn)
        .await?;
    audit(
        &mut *conn,
        actor,
        "admin.revoke",
        &account_audit_target(target),
        serde_json::json!({}),
    )
    .await?;
    Ok(true)
}

/// A source in the admin overview: no address, no credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceOverview {
    pub id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
    pub status: SourceStatus,
    /// The owner as [`account_label`] names it to an admin.
    pub owner: String,
    /// Profiles (of any account) the source is assigned to.
    pub profiles: i64,
    /// Accesses granted to accounts other than the owner.
    pub grants: i64,
}

/// All sources of all accounts, by owner and name.
pub async fn all_sources(db: &PgPool, actor: &Actor) -> Result<Vec<SourceOverview>, Error> {
    if !actor.is_admin {
        return Err(Error::NotFound);
    }
    type Row = (
        uuid::Uuid,
        String,
        SourceType,
        SourceStatus,
        Option<String>,
        Option<String>,
        i64,
        i64,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id, s.name, s.type AS kind, s.status,
                nullif(btrim(m.display_name), ''), u.email::text,
                (SELECT count(*) FROM tivio.profile_sources ps WHERE ps.source_id = s.id),
                (SELECT count(*) FROM tivio.source_accesses a
                  WHERE a.source_id = s.id AND a.granted_to <> s.owner_user_id)
           FROM tivio.sources s
           LEFT JOIN auth.users u ON u.id = s.owner_user_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = s.owner_user_id",
    )
    .fetch_all(db)
    .await?;
    let mut sources: Vec<SourceOverview> = rows
        .into_iter()
        .map(
            |(id, name, kind, status, display_name, email, profiles, grants)| SourceOverview {
                id,
                name,
                kind,
                status,
                owner: account_label(display_name.as_deref(), email.as_deref(), actor),
                profiles,
                grants,
            },
        )
        .collect();
    sources.sort_by_cached_key(|s| (s.owner.to_lowercase(), s.name.to_lowercase(), s.id));
    Ok(sources)
}

/// One audit log entry with its actor's name parts.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct AuditEntry {
    /// Milliseconds since the epoch (shown in the configured zone).
    pub at_ms: i64,
    pub actor_user_id: Option<UserId>,
    pub actor_display_name: Option<String>,
    /// `None` when the acting account no longer exists.
    pub actor_email: Option<String>,
    pub action: String,
    pub target: Option<String>,
    pub details: serde_json::Value,
}

/// Audit entries, newest first: `limit` entries after skipping `offset`.
pub async fn audit_entries(
    db: &PgPool,
    actor: &Actor,
    offset: i64,
    limit: i64,
) -> Result<Vec<AuditEntry>, Error> {
    if !actor.is_admin {
        return Err(Error::NotFound);
    }
    Ok(sqlx::query_as(
        "SELECT (extract(epoch FROM l.at) * 1000)::bigint AS at_ms,
                l.actor_user_id,
                nullif(btrim(m.display_name), '') AS actor_display_name,
                u.email::text AS actor_email,
                l.action, l.target, l.details
           FROM tivio.audit_log l
           LEFT JOIN auth.users u ON u.id = l.actor_user_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = l.actor_user_id
          ORDER BY l.id DESC
          OFFSET $1 LIMIT $2",
    )
    .bind(offset)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Key of the advisory lock that serialises admin-count changes across
/// processes ("tivioadm").
const ADMIN_CHANGES_LOCK: i64 = 0x7469_7669_6f61_646d;

/// Takes the transaction-scoped advisory lock for changes that can affect
/// the number of usable admins (grant, revoke, ban, delete). It does not
/// touch any row, so GoTrue's cascades never wait for it.
pub async fn lock_admin_changes(conn: &mut PgConnection) -> Result<(), Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(ADMIN_CHANGES_LOCK)
        .execute(conn)
        .await?;
    Ok(())
}

/// Profiles of other accounts that have a source of `owner` assigned (through
/// grants). Deleting `owner` removes those assignments by cascade;
/// their managed add-on rows must then be synced with [`resync_profiles`].
pub async fn foreign_profiles_of_owner(
    conn: &mut PgConnection,
    owner: UserId,
) -> Result<Vec<ProfileRef>, Error> {
    let rows: Vec<(UserId, i16)> = sqlx::query_as(
        "SELECT DISTINCT ps.user_id, ps.profile_index
           FROM tivio.profile_sources ps
           JOIN tivio.sources s ON s.id = ps.source_id
          WHERE s.owner_user_id = $1 AND ps.user_id <> $1",
    )
    .bind(owner)
    .fetch_all(conn)
    .await?;
    Ok(profile_refs(rows))
}

/// Brings the managed add-on rows of `profiles` in line with their
/// assignments, in a transaction of its own.
pub async fn resync_profiles(
    db: &PgPool,
    public_url: &str,
    profiles: &[ProfileRef],
) -> Result<(), Error> {
    let mut tx = db.begin().await?;
    sync_addon_rows(&mut tx, public_url, profiles).await?;
    tx.commit().await?;
    Ok(())
}
