//! Root's administration data: the account list, account metadata, the
//! overview of all sources and the audit log. Only [`Actor::Root`] may read
//! it; user accounts have no administration rights.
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
        "INSERT INTO tivio.audit_log (actor_user_id, actor_kind, action, target, details)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(actor.user_id())
    .bind(actor.kind())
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

/// An account in Root's account list.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AccountRow {
    pub user_id: UserId,
    /// Trimmed display name, `None` when unset or blank.
    pub display_name: Option<String>,
    /// Full address (Root sees it, R35); empty when the account has none.
    pub email: String,
    /// Profile 1 always counts, like in the profile pages.
    pub profiles: i64,
    /// Sources the account owns.
    pub sources: i64,
    /// Banned in GoTrue or disabled in Tivio.
    pub banned: bool,
    /// Marked by Root as an account of the own household (migration 20);
    /// `false` (public) without a metadata row.
    pub home_network: bool,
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
                coalesce(m.home_network, false) AS home_network,
                (extract(epoch FROM u.created_at) * 1000)::bigint AS created_ms
           FROM auth.users u
           LEFT JOIN tivio.accounts_meta m ON m.user_id = u.id
          WHERE u.deleted_at IS NULL
          ORDER BY lower(coalesce(nullif(btrim(m.display_name), ''), u.email::text, '')), u.id",
    )
    .fetch_all(db)
    .await?)
}

/// One account a Root action is about; `None` when it does not exist or
/// is deleted.
pub async fn admin_account(db: &PgPool, user: UserId) -> Result<Option<AccountRow>, Error> {
    Ok(sqlx::query_as(
        "SELECT u.id AS user_id,
                nullif(btrim(m.display_name), '') AS display_name,
                coalesce(u.email::text, '') AS email,
                0::int8 AS profiles,
                0::int8 AS sources,
                coalesce(u.banned_until > now(), false) OR m.disabled_at IS NOT NULL AS banned,
                coalesce(m.home_network, false) AS home_network,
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
/// entry, inside the caller's transaction. `created_by` stays empty when
/// Root creates it.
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
    .bind(actor.user_id())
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

/// Marks an account as a home network account (`on`) or public again, with
/// its audit entry (`account.home_network`, `{"on": …}`), inside the
/// caller's transaction (Root only). An account without a metadata row gets
/// one.
pub async fn set_account_home_network_in(
    conn: &mut PgConnection,
    actor: &Actor,
    user: UserId,
    on: bool,
) -> Result<(), Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    sqlx::query(
        "INSERT INTO tivio.accounts_meta (user_id, home_network)
         VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET home_network = excluded.home_network",
    )
    .bind(user)
    .bind(on)
    .execute(&mut *conn)
    .await?;
    audit(
        &mut *conn,
        actor,
        "account.home_network",
        &account_audit_target(user),
        serde_json::json!({ "on": on }),
    )
    .await
}

/// How many sources wait for Root's decision (Root only).
pub async fn submitted_count(db: &PgPool, actor: &Actor) -> Result<i64, Error> {
    if !actor.is_root() {
        return Err(Error::Forbidden);
    }
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM tivio.sources WHERE status = 'submitted'")
            .fetch_one(db)
            .await?,
    )
}

/// A source in Root's overview: no address, no credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceOverview {
    pub id: uuid::Uuid,
    pub name: String,
    pub kind: SourceType,
    pub status: SourceStatus,
    /// The owner as [`account_label`] names it to Root; `Root` for its own.
    pub owner: String,
    /// A source of Root (no owning account).
    pub root: bool,
    /// Profiles (of any account) the source is assigned to.
    pub profiles: i64,
    /// Accesses granted to accounts other than the owner.
    pub grants: i64,
}

/// All sources of Root and of all accounts: Root's first, then by owner and
/// name.
pub async fn all_sources(db: &PgPool, actor: &Actor) -> Result<Vec<SourceOverview>, Error> {
    if !actor.is_root() {
        return Err(Error::NotFound);
    }
    type Row = (
        uuid::Uuid,
        String,
        SourceType,
        SourceStatus,
        bool,
        Option<String>,
        Option<String>,
        i64,
        i64,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT s.id, s.name, s.type AS kind, s.status, s.owner_user_id IS NULL,
                nullif(btrim(m.display_name), ''), u.email::text,
                (SELECT count(*) FROM tivio.profile_sources ps WHERE ps.source_id = s.id),
                (SELECT count(*) FROM tivio.source_accesses a
                  WHERE a.source_id = s.id AND a.granted_to IS NOT NULL
                    AND a.granted_to IS DISTINCT FROM s.owner_user_id)
           FROM tivio.sources s
           LEFT JOIN auth.users u ON u.id = s.owner_user_id
           LEFT JOIN tivio.accounts_meta m ON m.user_id = s.owner_user_id",
    )
    .fetch_all(db)
    .await?;
    let mut sources: Vec<SourceOverview> = rows
        .into_iter()
        .map(
            |(id, name, kind, status, root, display_name, email, profiles, grants)| {
                SourceOverview {
                    id,
                    name,
                    kind,
                    status,
                    owner: if root {
                        ROOT_LABEL.to_owned()
                    } else {
                        account_label(display_name.as_deref(), email.as_deref(), actor)
                    },
                    root,
                    profiles,
                    grants,
                }
            },
        )
        .collect();
    sources.sort_by_cached_key(|s| (!s.root, s.owner.to_lowercase(), s.name.to_lowercase(), s.id));
    Ok(sources)
}

/// How Root is named in the administration pages and the audit log.
pub const ROOT_LABEL: &str = "Root";

/// One audit log entry with its actor's name parts.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct AuditEntry {
    /// Milliseconds since the epoch (shown in the configured zone).
    pub at_ms: i64,
    /// Root acted (no account id, no name parts).
    pub actor_is_root: bool,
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
    if !actor.is_root() {
        return Err(Error::NotFound);
    }
    Ok(sqlx::query_as(
        "SELECT (extract(epoch FROM l.at) * 1000)::bigint AS at_ms,
                l.actor_kind = 'root' AS actor_is_root,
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
