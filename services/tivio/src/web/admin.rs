//! Super-admin pages under `/manage/verwaltung`: accounts (create with an
//! invitation link, reset link, ban, delete, admin rights), all sources and
//! the audit log. Submissions and the management of single sources and of
//! an account's sources are in [`super::admin_sources`].
//!
//! Everything here is for admins only; everyone else gets `404`, like an
//! unknown page. Invitation and reset links are shown once on the response
//! page and never stored or logged (not in the audit log either). Changes
//! that also happen in GoTrue keep their database part and audit entry in a
//! transaction that is only committed after GoTrue agreed.

use std::collections::HashMap;

use askama::Template;
use axum::Form;
use axum::Router;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use tokio::sync::Mutex;

use super::profiles::{kind_label, not_found};
use super::{Account, OVERVIEW_PATH, layout};
use crate::AppState;
use crate::db::{self, AccountRow, Actor, UserId};
use crate::gotrue::GoTrueError;
use crate::i18n::{Lang, Texts};
use crate::session::INVITE_PATH;

const ACCOUNTS_PATH: &str = "/manage/verwaltung";
const DISPLAY_NAME_MAX_CHARS: usize = 60;
const EMAIL_MAX_LEN: usize = 254;
/// Audit entries per page.
pub const AUDIT_PAGE_SIZE: i64 = 200;
/// Highest page number accepted (keeps the offset far from overflowing).
const AUDIT_MAX_PAGE: i64 = 1_000_000;

/// Serialises the changes that can affect the number of admins (ban,
/// delete, grant, revoke): the last-admin check and the change must not
/// interleave with another admin's. Within the process this mutex; across
/// processes their transactions also take [`db::lock_admin_changes`].
pub(super) static ADMIN_CHANGES: Mutex<()> = Mutex::const_new(());

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(ACCOUNTS_PATH, get(accounts))
        .route("/manage/verwaltung/konten", post(create))
        .route(
            "/manage/verwaltung/konten/{id}/reset-link",
            post(reset_link),
        )
        .route("/manage/verwaltung/konten/{id}/sperren", post(ban))
        .route("/manage/verwaltung/konten/{id}/entsperren", post(unban))
        .route("/manage/verwaltung/konten/{id}/loeschen", post(delete))
        .route("/manage/verwaltung/admins/{id}", post(grant))
        .route("/manage/verwaltung/admins/{id}/entziehen", post(revoke))
        .route("/manage/verwaltung/quellen", get(sources))
        .route("/manage/verwaltung/protokoll", get(audit_log))
}

pub(super) fn internal(lang: Lang, e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Verwaltung: Fehler");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        lang.texts().error_internal,
    )
        .into_response()
}

fn back() -> Response {
    Redirect::to(ACCOUNTS_PATH).into_response()
}

/// The signed-in account, if it is an admin; `404` otherwise.
pub struct Admin(pub Account);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let account = Account::from_request_parts(parts, state).await?;
        if !account.actor.is_admin {
            return Err(not_found());
        }
        Ok(Admin(account))
    }
}

/// The account in the `{id}` of the route; `404` unless it exists and is
/// not deleted. Extract it after [`Admin`].
pub struct Target(pub AccountRow);

impl FromRequestParts<AppState> for Target {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Ok(Path(params)) =
            Path::<HashMap<String, String>>::from_request_parts(parts, state).await
        else {
            return Err(not_found());
        };
        let Some(id) = params
            .get("id")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
        else {
            return Err(not_found());
        };
        match db::admin_account(&state.db, id).await {
            Ok(Some(row)) => Ok(Target(row)),
            Ok(None) => Err(not_found()),
            Err(e) => Err(internal(Lang::default(), e)),
        }
    }
}

/// Re-checks, under [`ADMIN_CHANGES`], that the actor is still an admin
/// (another admin may have just revoked or deleted it); the response to
/// send when it is not.
async fn lost_admin(state: &AppState, actor: &Actor) -> Option<Response> {
    match db::load_actor(&state.db, actor.user_id).await {
        Ok(Some(current)) if current.is_admin => None,
        Ok(_) => Some(not_found()),
        Err(e) => Some(internal(Lang::default(), e)),
    }
}

/// How an account is named in the admin pages: display name, else e-mail.
pub(super) fn label(display_name: Option<&str>, email: &str, viewer: &Actor) -> String {
    db::account_label(display_name, Some(email), viewer)
}

// ---------------------------------------------------------------------------
// Account list
// ---------------------------------------------------------------------------

struct AccountView {
    id: UserId,
    name: String,
    email: String,
    profiles: i64,
    sources: i64,
    banned: bool,
    is_admin: bool,
    created: String,
    is_me: bool,
}

#[derive(Template)]
#[template(path = "admin_accounts.html")]
struct AccountsTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    error: Option<&'a str>,
    /// Values of the create form after a failed attempt.
    form_email: &'a str,
    form_name: &'a str,
    accounts: Vec<AccountView>,
}

async fn accounts_page(
    state: &AppState,
    lang: Lang,
    account: &Account,
    status: StatusCode,
    error: Option<&str>,
    form: Option<&CreateForm>,
) -> Response {
    let t = lang.texts();
    let rows = match db::admin_accounts(&state.db).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let me = account.actor.user_id;
    let accounts = rows
        .into_iter()
        .map(|row| AccountView {
            id: row.user_id,
            name: label(row.display_name.as_deref(), &row.email, &account.actor),
            email: row.email,
            profiles: row.profiles,
            sources: row.sources,
            banned: row.banned,
            is_admin: row.is_admin,
            created: row
                .created_ms
                .map(|ms| crate::time::format_date(&state.config.timezone, lang, ms))
                .unwrap_or_default(),
            is_me: row.user_id == me,
        })
        .collect();
    let body = layout::render(&AccountsTemplate {
        t,
        csrf: &account.csrf,
        error,
        form_email: form.map_or("", |f| f.email.trim()),
        form_name: form.map_or("", |f| f.display_name.trim()),
        accounts,
    });
    (
        status,
        layout::page(
            lang,
            t.nav_admin_accounts,
            Some(account.viewer(layout::Nav::AdminAccounts)),
            body,
        ),
    )
        .into_response()
}

pub async fn accounts(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
) -> Response {
    accounts_page(&state, lang, &account, StatusCode::OK, None, None).await
}

// ---------------------------------------------------------------------------
// Invitation and reset links
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "admin_link.html")]
struct LinkTemplate<'a> {
    t: &'static Texts,
    static_prefix: &'static str,
    asset_version: &'static str,
    title: &'a str,
    name: &'a str,
    link: &'a str,
}

/// The page that shows a link once: never cached, never stored.
fn link_page(
    state: &AppState,
    lang: Lang,
    account: &Account,
    title: &str,
    name: &str,
    token: &str,
) -> Response {
    let t = lang.texts();
    let link = invite_url(&state.config.public_url, token);
    let body = layout::render(&LinkTemplate {
        t,
        static_prefix: super::STATIC_PREFIX,
        asset_version: super::asset_version(),
        title,
        name,
        link: &link,
    });
    (
        [(header::CACHE_CONTROL, "no-store")],
        layout::page(
            lang,
            title,
            Some(account.viewer(layout::Nav::AdminAccounts)),
            body,
        ),
    )
        .into_response()
}

/// `{public_url}/manage/einladung?token={token}`.
pub fn invite_url(public_url: &str, token: &str) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.append_pair("token", token);
    format!(
        "{}{INVITE_PATH}?{}",
        public_url.trim_end_matches('/'),
        query.finish()
    )
}

#[derive(Deserialize)]
pub struct CreateForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    display_name: String,
}

impl CreateForm {
    /// Trimmed e-mail address and display name, or the message to show.
    fn validate(&self, t: &'static Texts) -> Result<(String, String), &'static str> {
        let email = self.email.trim();
        let valid_email = email.len() <= EMAIL_MAX_LEN
            && !email.chars().any(|c| c.is_whitespace() || c.is_control())
            && email
                .rsplit_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty());
        if !valid_email {
            return Err(t.error_account_email);
        }
        let name = self.display_name.trim();
        if name.is_empty()
            || name.chars().count() > DISPLAY_NAME_MAX_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(t.error_account_name);
        }
        Ok((email.to_owned(), name.to_owned()))
    }
}

pub async fn create(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Form(form): Form<CreateForm>,
) -> Response {
    let t = lang.texts();
    let fail = |status, message| {
        let (state, account, form) = (&state, &account, &form);
        async move { accounts_page(state, lang, account, status, Some(message), Some(form)).await }
    };
    let (email, name) = match form.validate(t) {
        Ok(valid) => valid,
        Err(message) => return fail(StatusCode::UNPROCESSABLE_ENTITY, message).await,
    };
    let actor = &account.actor;
    let user = match state.gotrue.admin_create_user(&email).await {
        Ok(user) => user,
        // Address taken or not accepted; anything else (401, 403, …) is a
        // configuration problem, not the admin's input.
        Err(GoTrueError::Rejected(status))
            if status == StatusCode::UNPROCESSABLE_ENTITY || status == StatusCode::BAD_REQUEST =>
        {
            tracing::info!(%status, "Konto anlegen: GoTrue lehnt ab");
            return fail(StatusCode::CONFLICT, t.error_account_exists).await;
        }
        Err(e) => {
            tracing::warn!(error = %e, "Konto anlegen: GoTrue nicht verfügbar");
            return fail(StatusCode::BAD_GATEWAY, t.error_accounts_unavailable).await;
        }
    };
    let stored = async {
        let mut tx = state.db.begin().await?;
        db::create_account_meta_in(&mut tx, actor, user, &email, &name).await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    if let Err(e) = stored {
        tracing::error!(error = %e, %user, "Konto anlegen: Datenbank, Konto wird in GoTrue wieder gelöscht");
        if let Err(e) = state.gotrue.admin_delete(user).await {
            tracing::error!(error = %e, %user, "Konto anlegen: Rücknahme in GoTrue fehlgeschlagen");
        }
        return fail(StatusCode::INTERNAL_SERVER_ERROR, t.error_internal).await;
    }
    match state.gotrue.admin_generate_recovery(&email).await {
        Ok(token) => link_page(
            &state,
            lang,
            &account,
            t.admin_link_created_title,
            &name,
            &token,
        ),
        Err(e) => {
            tracing::warn!(error = %e, %user, "Einladungslink nicht erzeugt");
            accounts_page(
                &state,
                lang,
                &account,
                StatusCode::BAD_GATEWAY,
                Some(t.error_link_failed),
                None,
            )
            .await
        }
    }
}

pub async fn reset_link(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Target(target): Target,
) -> Response {
    let t = lang.texts();
    if target.email.is_empty() {
        return accounts_page(
            &state,
            lang,
            &account,
            StatusCode::CONFLICT,
            Some(t.error_account_email),
            None,
        )
        .await;
    }
    // The entry is committed only once the link exists; the link is shown
    // only once the entry is committed.
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &mut *tx,
        &account.actor,
        "account.reset_link",
        &db::account_audit_target(target.user_id),
        serde_json::json!({}),
    )
    .await
    {
        return internal(lang, e);
    }
    let token = match state.gotrue.admin_generate_recovery(&target.email).await {
        Ok(token) => token,
        Err(e) => {
            tracing::warn!(error = %e, user = %target.user_id, "Reset-Link nicht erzeugt");
            return accounts_page(
                &state,
                lang,
                &account,
                StatusCode::BAD_GATEWAY,
                Some(t.error_accounts_unavailable),
                None,
            )
            .await;
        }
    };
    if let Err(e) = tx.commit().await {
        return internal(lang, e);
    }
    let name = label(
        target.display_name.as_deref(),
        &target.email,
        &account.actor,
    );
    link_page(
        &state,
        lang,
        &account,
        t.admin_link_reset_title,
        &name,
        &token,
    )
}

// ---------------------------------------------------------------------------
// Ban, delete
// ---------------------------------------------------------------------------

async fn set_banned(
    state: AppState,
    lang: Lang,
    account: Account,
    target: AccountRow,
    banned: bool,
) -> Response {
    let t = lang.texts();
    if banned && target.user_id == account.actor.user_id {
        return accounts_page(
            &state,
            lang,
            &account,
            StatusCode::CONFLICT,
            Some(t.error_self_ban),
            None,
        )
        .await;
    }
    let _guard = ADMIN_CHANGES.lock().await;
    if let Some(response) = lost_admin(&state, &account.actor).await {
        return response;
    }
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    let disabled = async {
        db::lock_admin_changes(&mut tx).await?;
        db::set_account_disabled_in(&mut tx, &account.actor, target.user_id, banned).await
    }
    .await;
    if let Err(e) = disabled {
        return internal(lang, e);
    }
    // GoTrue first decides; without its consent the transaction rolls back.
    // Either half alone keeps the account out (a ban in GoTrue or
    // `disabled_at`), so a failed commit after an unban errs on the safe side.
    if let Err(e) = state.gotrue.admin_ban(target.user_id, banned).await {
        tracing::warn!(error = %e, user = %target.user_id, banned, "Sperren/Entsperren in GoTrue fehlgeschlagen");
        drop(tx);
        return accounts_page(
            &state,
            lang,
            &account,
            StatusCode::BAD_GATEWAY,
            Some(t.error_accounts_unavailable),
            None,
        )
        .await;
    }
    if let Err(e) = tx.commit().await {
        return internal(lang, e);
    }
    back()
}

pub async fn ban(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Target(target): Target,
) -> Response {
    set_banned(state, lang, account, target, true).await
}

pub async fn unban(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Target(target): Target,
) -> Response {
    set_banned(state, lang, account, target, false).await
}

pub async fn delete(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Target(target): Target,
) -> Response {
    let t = lang.texts();
    let refuse = |message| {
        let (state, account) = (&state, &account);
        async move {
            accounts_page(
                state,
                lang,
                account,
                StatusCode::CONFLICT,
                Some(message),
                None,
            )
            .await
        }
    };
    if target.user_id == account.actor.user_id {
        return refuse(t.error_self_delete).await;
    }
    let _guard = ADMIN_CHANGES.lock().await;
    if let Some(response) = lost_admin(&state, &account.actor).await {
        return response;
    }
    let mut tx = match state.db.begin().await {
        Ok(tx) => tx,
        Err(e) => return internal(lang, e),
    };
    // No row locks in this transaction (only the advisory lock): GoTrue's
    // delete cascades into the tivio tables and would wait for them.
    if let Err(e) = db::lock_admin_changes(&mut tx).await {
        return internal(lang, e);
    }
    match db::ensure_other_admin(&mut tx, target.user_id).await {
        Ok(()) => {}
        Err(db::Error::LastAdmin) => {
            drop(tx);
            return refuse(t.error_last_admin).await;
        }
        Err(e) => return internal(lang, e),
    }
    // Other accounts' profiles that use the target's sources (through
    // grants): the cascade drops their assignments, their managed add-on
    // rows and keys must follow.
    let foreign = match db::foreign_profiles_of_owner(&mut tx, target.user_id).await {
        Ok(foreign) => foreign,
        Err(e) => return internal(lang, e),
    };
    if let Err(e) = db::audit(
        &mut *tx,
        &account.actor,
        "account.delete",
        &db::account_audit_target(target.user_id),
        serde_json::json!({ "email": target.email, "display_name": target.display_name }),
    )
    .await
    {
        return internal(lang, e);
    }
    if let Err(e) = state.gotrue.admin_delete(target.user_id).await {
        tracing::warn!(error = %e, user = %target.user_id, "Löschen in GoTrue fehlgeschlagen");
        drop(tx);
        return accounts_page(
            &state,
            lang,
            &account,
            StatusCode::BAD_GATEWAY,
            Some(t.error_accounts_unavailable),
            None,
        )
        .await;
    }
    let committed = tx.commit().await;
    // The account is gone either way: tidy up the other accounts' add-ons.
    if let Err(e) = db::resync_profiles(&state.db, &state.config.public_url, &foreign).await {
        let profiles: Vec<String> = foreign
            .iter()
            .map(|p| format!("{}:{}", p.user_id, p.profile_index))
            .collect();
        tracing::error!(error = %e, user = %target.user_id, ?profiles, "Konto gelöscht, Add-on-Zeilen anderer Konten nicht abgeglichen");
    }
    if let Err(e) = committed {
        tracing::error!(error = %e, user = %target.user_id, "Konto gelöscht, Protokolleintrag fehlgeschlagen");
        return internal(lang, e);
    }
    back()
}

// ---------------------------------------------------------------------------
// Admin rights
// ---------------------------------------------------------------------------

pub async fn grant(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Target(target): Target,
) -> Response {
    let _guard = ADMIN_CHANGES.lock().await;
    if let Some(response) = lost_admin(&state, &account.actor).await {
        return response;
    }
    let granted = async {
        let mut tx = state.db.begin().await?;
        db::lock_admin_changes(&mut tx).await?;
        db::grant_admin_in(&mut tx, &account.actor, target.user_id).await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match granted {
        Ok(()) => back(),
        Err(e) => internal(lang, e),
    }
}

pub async fn revoke(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Target(target): Target,
) -> Response {
    let _guard = ADMIN_CHANGES.lock().await;
    if let Some(response) = lost_admin(&state, &account.actor).await {
        return response;
    }
    let revoked = async {
        let mut tx = state.db.begin().await?;
        db::lock_admin_changes(&mut tx).await?;
        db::revoke_admin_in(&mut tx, &account.actor, target.user_id).await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match revoked {
        // Without the right, the admin pages are gone for yourself.
        Ok(()) if target.user_id == account.actor.user_id => {
            Redirect::to(OVERVIEW_PATH).into_response()
        }
        Ok(()) => back(),
        Err(db::Error::LastAdmin) => {
            accounts_page(
                &state,
                lang,
                &account,
                StatusCode::CONFLICT,
                Some(lang.texts().error_last_admin),
                None,
            )
            .await
        }
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// All sources
// ---------------------------------------------------------------------------

struct SourceView {
    id: uuid::Uuid,
    name: String,
    kind: &'static str,
    owner: String,
    status: &'static str,
    status_label: &'static str,
    profiles: i64,
    grants: i64,
}

#[derive(Template)]
#[template(path = "admin_sources.html")]
struct SourcesTemplate {
    t: &'static Texts,
    sources: Vec<SourceView>,
}

pub async fn sources(State(state): State<AppState>, lang: Lang, Admin(account): Admin) -> Response {
    let t = lang.texts();
    let rows = match db::all_sources(&state.db, &account.actor).await {
        Ok(rows) => rows,
        Err(e) => return internal(lang, e),
    };
    let sources = rows
        .into_iter()
        .map(|s| SourceView {
            id: s.id,
            name: s.name,
            kind: kind_label(s.kind),
            owner: s.owner,
            status: super::sources::status_value(s.status),
            status_label: super::sources::status_label(t, s.status),
            profiles: s.profiles,
            grants: s.grants,
        })
        .collect();
    let body = layout::render(&SourcesTemplate { t, sources });
    layout::page(
        lang,
        t.nav_admin_sources,
        Some(account.viewer(layout::Nav::AdminSources)),
        body,
    )
    .into_response()
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

struct AuditView {
    at: String,
    actor: String,
    action: String,
    target: String,
    /// Compact JSON; empty for `{}`. Escaped by the template like all text.
    details: String,
}

#[derive(Template)]
#[template(path = "admin_audit.html")]
struct AuditTemplate {
    t: &'static Texts,
    page: i64,
    has_newer: bool,
    has_older: bool,
    entries: Vec<AuditView>,
}

#[derive(Deserialize)]
pub struct AuditQuery {
    seite: Option<String>,
}

/// Page number from `?seite=`: 1 for anything missing or unusable.
fn page_number(raw: Option<&str>) -> i64 {
    raw.and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|n| (1..=AUDIT_MAX_PAGE).contains(n))
        .unwrap_or(1)
}

pub async fn audit_log(
    State(state): State<AppState>,
    lang: Lang,
    Admin(account): Admin,
    Query(query): Query<AuditQuery>,
) -> Response {
    let t = lang.texts();
    let page = page_number(query.seite.as_deref());
    let offset = (page - 1) * AUDIT_PAGE_SIZE;
    // One more than shown, to know whether an older page exists.
    let mut rows =
        match db::audit_entries(&state.db, &account.actor, offset, AUDIT_PAGE_SIZE + 1).await {
            Ok(rows) => rows,
            Err(e) => return internal(lang, e),
        };
    let has_older = rows.len() as i64 > AUDIT_PAGE_SIZE;
    rows.truncate(AUDIT_PAGE_SIZE as usize);
    let actor = &account.actor;
    let entries = rows
        .into_iter()
        .map(|row| {
            let name = db::account_label(
                row.actor_display_name.as_deref(),
                row.actor_email.as_deref(),
                actor,
            );
            let who = match (row.actor_user_id, name.is_empty()) {
                (_, false) => name,
                (Some(id), true) => format!("{} ({})", t.audit_actor_deleted, short_id(id)),
                (None, true) => "–".to_owned(),
            };
            let details = match &row.details {
                serde_json::Value::Object(map) if map.is_empty() => String::new(),
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            };
            AuditView {
                at: crate::time::format_seconds(&state.config.timezone, lang, row.at_ms),
                actor: who,
                action: row.action,
                target: row.target.unwrap_or_default(),
                details,
            }
        })
        .collect();
    let body = layout::render(&AuditTemplate {
        t,
        page,
        has_newer: page > 1,
        has_older,
        entries,
    });
    layout::page(
        lang,
        t.nav_admin_audit,
        Some(account.viewer(layout::Nav::AdminAudit)),
        body,
    )
    .into_response()
}

/// The first block of a UUID, enough to tell deleted accounts apart.
fn short_id(id: UserId) -> String {
    id.to_string().chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_url_encodes_the_token() {
        assert_eq!(
            invite_url("https://tivio.example/", "abc123"),
            "https://tivio.example/manage/einladung?token=abc123"
        );
        assert_eq!(
            invite_url("https://tivio.example", "a+b&c"),
            "https://tivio.example/manage/einladung?token=a%2Bb%26c"
        );
    }

    #[test]
    fn page_numbers_are_bounded() {
        assert_eq!(page_number(None), 1);
        assert_eq!(page_number(Some("3")), 3);
        for bad in ["0", "-1", "abc", "", "9999999999999"] {
            assert_eq!(page_number(Some(bad)), 1, "{bad}");
        }
    }
}
