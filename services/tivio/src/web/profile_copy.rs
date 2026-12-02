//! "Einstellungen kopieren" on the profile page:
//! `POST /manage/profile/{index}/kopieren` copies settings of another
//! profile of the own account into profile `index` (the target).
//!
//! - TV / Handy: the source's settings snapshot of that device
//!   (`sync_pull_profile_settings_blob`) is written to the target as a
//!   whole, guarded against the target's current `updated_at` (created when
//!   the target has none). A device the source has no snapshot for is
//!   skipped and named.
//! - Schlüssel: the access keys of the Services page (TMDB, MDBList, Anime
//!   Skip, IntroDB; never Trakt or other sign-ins) go from the source's
//!   credential rows (else a key its snapshots still mirror) to the target's
//!   rows (`sync_push_provider_credentials`); without "überschreiben" only
//!   where the target has none. Keys only the target has always stay.
//!
//! Keys older apps mirror in a snapshot: without "Schlüssel" the copied
//! snapshot carries none; with it the same rule as for the rows decides
//! whether the source's mirror or the target's stays. Before its snapshot
//! is replaced, keys the target mirrors become credential rows where it has
//! none ([`Snapshot::replace`]), so none of the target's keys is lost.
//!
//! Everything runs through the gateway with the signed-in user's token, so
//! only the own account's profiles can be read or written. The super-admin
//! has no such session: the route is `404` for it. The result goes back to
//! the profile page (`?von=…&nach=…&kopiert=…`), failures are shown there
//! with what was and was not copied.

use axum::Form;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::profiles::{self, ProfileIndex, Scope};
use super::services::{key_definition, stored_key};
use super::settings::{KeyChange, Snapshot, credential_rows, push_keys};
use super::sync::{self, UserApi};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::session::UserSession;
use crate::settings_schema::services::{self as service_schema, ServiceKey};
use crate::settings_schema::{self as schema, Credential, Platform};
use crate::sync_api::SyncError;

/// Copy order and the order in messages.
const DEVICES: [Platform; 2] = [Platform::Tv, Platform::Mobile];

/// The dialog's form.
#[derive(Deserialize)]
pub struct CopyForm {
    #[serde(default)]
    quelle: String,
    #[serde(default)]
    tv: Option<String>,
    #[serde(default)]
    handy: Option<String>,
    #[serde(default)]
    schluessel: Option<String>,
    #[serde(default)]
    ueberschreiben: Option<String>,
}

/// The result of a copy as the profile page reads it back.
#[derive(Debug, Default, Deserialize)]
pub struct CopyQuery {
    #[serde(default)]
    von: Option<String>,
    #[serde(default)]
    nach: Option<String>,
    /// Copied devices (`tv`, `handy`) and key providers.
    #[serde(default)]
    kopiert: Option<String>,
    /// Devices skipped: the source has no snapshot.
    #[serde(default)]
    fehlt: Option<String>,
    /// Key providers kept in the target.
    #[serde(default)]
    behalten: Option<String>,
    /// Keys were asked for, the source has none.
    #[serde(default)]
    keine: Option<String>,
}

/// What a copy did.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub from: i16,
    pub to: i16,
    devices: Vec<Platform>,
    skipped: Vec<Platform>,
    keys: Vec<&'static str>,
    kept: Vec<&'static str>,
    no_keys: bool,
}

fn device_token(platform: Platform) -> &'static str {
    match platform {
        Platform::Tv => "tv",
        Platform::Mobile => "handy",
    }
}

fn device_of(token: &str) -> Option<Platform> {
    DEVICES.into_iter().find(|p| device_token(*p) == token)
}

fn provider_of(token: &str) -> Option<&'static str> {
    service_schema::keys()
        .map(|k| k.provider)
        .find(|p| *p == token)
}

/// The provider as named in messages.
fn key_label(provider: &str) -> &str {
    match provider {
        "tmdb" => "TMDB",
        "mdblist" => "MDBList",
        "animeskip" => "AnimeSkip",
        "introdb" => "IntroDB",
        other => other,
    }
}

fn key_labels(providers: &[&str]) -> String {
    providers
        .iter()
        .map(|p| key_label(p))
        .collect::<Vec<_>>()
        .join(", ")
}

fn tokens(value: Option<&str>) -> impl Iterator<Item = &str> {
    value
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

impl Outcome {
    /// The query of the profile page showing this result.
    fn query(&self) -> String {
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.append_pair("von", &self.from.to_string());
        q.append_pair("nach", &self.to.to_string());
        let copied: Vec<&str> = self
            .devices
            .iter()
            .map(|p| device_token(*p))
            .chain(self.keys.iter().copied())
            .collect();
        if !copied.is_empty() {
            q.append_pair("kopiert", &copied.join(","));
        }
        if !self.skipped.is_empty() {
            let skipped: Vec<&str> = self.skipped.iter().map(|p| device_token(*p)).collect();
            q.append_pair("fehlt", &skipped.join(","));
        }
        if !self.kept.is_empty() {
            q.append_pair("behalten", &self.kept.join(","));
        }
        if self.no_keys {
            q.append_pair("keine", "1");
        }
        q.finish()
    }

    /// The result named by `query`; `None` without one. Unknown parts are
    /// ignored, so a changed link can only show a shorter message.
    pub fn from_query(query: &CopyQuery) -> Option<Outcome> {
        let index = |v: &Option<String>| v.as_deref()?.trim().parse::<i16>().ok();
        let (from, to) = (index(&query.von)?, index(&query.nach)?);
        let mut out = Outcome {
            from,
            to,
            no_keys: query.keine.is_some(),
            ..Outcome::default()
        };
        for token in tokens(query.kopiert.as_deref()) {
            if let Some(p) = device_of(token) {
                if !out.devices.contains(&p) {
                    out.devices.push(p);
                }
            } else if let Some(p) = provider_of(token)
                && !out.keys.contains(&p)
            {
                out.keys.push(p);
            }
        }
        for p in tokens(query.fehlt.as_deref()).filter_map(device_of) {
            if !out.skipped.contains(&p) {
                out.skipped.push(p);
            }
        }
        for p in tokens(query.behalten.as_deref()).filter_map(provider_of) {
            if !out.kept.contains(&p) {
                out.kept.push(p);
            }
        }
        out.devices.sort_by_key(|p| device_token(*p) != "tv");
        out.skipped.sort_by_key(|p| device_token(*p) != "tv");
        Some(out)
    }

    /// The message: what was copied (or "nothing" when `nothing` and
    /// nothing was), then what was skipped or kept.
    pub fn message(&self, t: &Texts, from: &str, to: &str, nothing: bool) -> String {
        let mut what = Vec::new();
        match (
            self.devices.contains(&Platform::Tv),
            self.devices.contains(&Platform::Mobile),
        ) {
            (true, true) => what.push(t.copy_what_tv_mobile.to_owned()),
            (true, false) => what.push(t.copy_what_tv.to_owned()),
            (false, true) => what.push(t.copy_what_mobile.to_owned()),
            (false, false) => {}
        }
        if !self.keys.is_empty() {
            what.push(t.copy_what_keys.replace("{keys}", &key_labels(&self.keys)));
        }
        let mut parts = Vec::new();
        if !what.is_empty() {
            parts.push(
                t.copy_done
                    .replace("{what}", &what.join(t.copy_and))
                    .replace("{from}", from)
                    .replace("{to}", to),
            );
        } else if nothing {
            parts.push(t.copy_nothing.to_owned());
        }
        for p in &self.skipped {
            let text = match p {
                Platform::Tv => t.copy_skipped_tv,
                Platform::Mobile => t.copy_skipped_mobile,
            };
            parts.push(text.replace("{from}", from));
        }
        if !self.kept.is_empty() {
            parts.push(
                t.copy_keys_kept
                    .replace("{keys}", &key_labels(&self.kept))
                    .replace("{to}", to),
            );
        }
        if self.no_keys {
            parts.push(t.copy_keys_none.replace("{from}", from));
        }
        parts.join(" ")
    }
}

/// What the form asks for.
struct Plan {
    from: i16,
    to: i16,
    devices: Vec<Platform>,
    keys: bool,
    overwrite: bool,
}

pub async fn copy(
    State(state): State<AppState>,
    lang: Lang,
    scope: Scope,
    ProfileIndex(to): ProfileIndex,
    session: Option<UserSession>,
    Form(form): Form<CopyForm>,
) -> Response {
    // The super-admin has no session for the account's gateway data.
    let (false, Some(UserSession(session))) = (scope.admin(), session) else {
        return profiles::not_found();
    };
    let t = lang.texts();
    let names = match profiles::profile_names(&state, &scope, t).await {
        Ok(names) => names,
        Err(e) => return profiles::internal(lang, e),
    };
    if !names.iter().any(|(i, _)| *i == to) {
        return profiles::not_found();
    }
    let refuse = |status, message| {
        profiles::profiles_page(&state, lang, &scope, status, Some(message), None)
    };
    let Some(from) = form
        .quelle
        .trim()
        .parse::<i16>()
        .ok()
        .filter(|i| names.iter().any(|(n, _)| n == i))
    else {
        return refuse(StatusCode::BAD_REQUEST, t.error_copy_source).await;
    };
    if from == to {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, t.error_copy_same).await;
    }
    let devices: Vec<Platform> = DEVICES
        .into_iter()
        .filter(|p| match p {
            Platform::Tv => form.tv.is_some(),
            Platform::Mobile => form.handy.is_some(),
        })
        .collect();
    let keys = form.schluessel.is_some();
    if devices.is_empty() && !keys {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, t.error_copy_nothing).await;
    }
    if let Some(response) = profiles::prepare_own(&state, lang, &scope, to).await {
        return response;
    }
    let plan = Plan {
        from,
        to,
        devices,
        keys,
        overwrite: keys && form.ueberschreiben.is_some(),
    };
    let name = |index: i16| {
        names
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, n)| n.as_str())
            .unwrap_or_default()
    };
    let api = UserApi::new(&state, session);
    let response = run(&state, lang, &scope, &api, &plan, (name(from), name(to))).await;
    api.finish(response)
}

/// The snapshots and credential rows a copy reads before writing anything.
struct Read {
    /// Per device of the plan: (source, target).
    snapshots: Vec<(Platform, Snapshot, Snapshot)>,
    /// The source's credential rows (keys never leave this value).
    source_rows: Value,
    target_rows: super::settings::CredentialRows,
}

async fn read(api: &UserApi<'_>, plan: &Plan) -> Result<Read, SyncError> {
    let mut snapshots = Vec::new();
    for platform in &plan.devices {
        let (source, target) = tokio::join!(
            Snapshot::pull(api, *platform, plan.from),
            Snapshot::pull(api, *platform, plan.to),
        );
        snapshots.push((*platform, source?, target?));
    }
    let (source_rows, target_rows) = if plan.keys {
        let (source, target) = tokio::join!(
            api.rpc::<Value>(
                "sync_pull_provider_credentials",
                json!({"p_profile_id": plan.from}),
            ),
            credential_rows(api, plan.to),
        );
        (source?, target?)
    } else {
        (Value::Null, Default::default())
    };
    Ok(Read {
        snapshots,
        source_rows,
        target_rows,
    })
}

impl Read {
    /// Whether the target has `key`: a credential row or a key one of the
    /// read target snapshots still mirrors.
    fn target_has(&self, key: &ServiceKey) -> bool {
        DEVICES.into_iter().any(|p| {
            key.credential(p).is_some_and(|c| {
                self.target_rows.has(c)
                    || self.snapshots.iter().any(|(sp, _, target)| {
                        *sp == p && schema::mirrored_credential(c, &target.blob).is_some()
                    })
            })
        })
    }

    /// The source's value of `key`: its credential row, else a key one of
    /// the read source snapshots still mirrors.
    fn source_value(&self, key: &ServiceKey, credential: &Credential) -> Option<String> {
        stored_key(&self.source_rows, &credential.provider, &credential.field).or_else(|| {
            self.snapshots.iter().find_map(|(p, source, _)| {
                let c = key.credential(*p)?;
                schema::mirrored_credential(c, &source.blob)
            })
        })
    }

    /// The snapshot to write for the target: the source's, with mirrored
    /// keys as the plan says (see the module documentation).
    fn blob(&self, plan: &Plan, platform: Platform, source: &Value, target: &Value) -> Value {
        let mut blob = source.clone();
        let none = json!({});
        for credential in &platform.schema().credentials {
            let key = service_schema::keys().find(|k| k.provider == credential.provider);
            let from = match key {
                // The source's mirror stays.
                Some(k) if plan.keys && (plan.overwrite || !self.target_has(k)) => continue,
                // The target keeps its own.
                Some(_) if plan.keys => target,
                // Not copied, or a key Tivio no longer offers (Debrid).
                _ => &none,
            };
            schema::replace_credential(credential, &mut blob, from);
        }
        blob
    }
}

async fn run(
    state: &AppState,
    lang: Lang,
    scope: &Scope,
    api: &UserApi<'_>,
    plan: &Plan,
    (from_name, to_name): (&str, &str),
) -> Response {
    let t = lang.texts();
    let read = match read(api, plan).await {
        Ok(read) => read,
        Err(e) => return profiles::rpc_failure(state, lang, scope, api, e, None).await,
    };
    let mut outcome = Outcome {
        from: plan.from,
        to: plan.to,
        ..Outcome::default()
    };
    // The keys to push, decided before any snapshot changes.
    let mut push: Vec<(&Credential, KeyChange)> = Vec::new();
    let mut pushed: Vec<&'static str> = Vec::new();
    if plan.keys {
        for key in service_schema::keys() {
            let (credential, _) = key_definition(key);
            let Some(value) = read.source_value(key, credential) else {
                continue;
            };
            if !plan.overwrite && read.target_has(key) {
                outcome.kept.push(key.provider);
            } else {
                push.push((credential, KeyChange::Set(value)));
                pushed.push(key.provider);
            }
        }
        outcome.no_keys = push.is_empty() && outcome.kept.is_empty();
    }
    let mut failed: Vec<(&'static str, SyncError)> = Vec::new();
    for (platform, source, target) in &read.snapshots {
        if !source.present {
            outcome.skipped.push(*platform);
            continue;
        }
        let blob = read.blob(plan, *platform, &source.blob, &target.blob);
        match target.replace(api, plan.to, *platform, blob).await {
            Ok(()) => outcome.devices.push(*platform),
            Err(SyncError::Unauthorized) if api.session_ended() => {
                return sync::session_rejected();
            }
            Err(e) => {
                tracing::warn!(profile = plan.to, device = platform.rpc_name(), error = %e, "Einstellungen nicht kopiert");
                let what = match platform {
                    Platform::Tv => t.copy_what_tv,
                    Platform::Mobile => t.copy_what_mobile,
                };
                failed.push((what, e));
            }
        }
    }
    match push_keys(api, plan.to, &push).await {
        Ok(()) => outcome.keys = pushed,
        Err(SyncError::Unauthorized) if api.session_ended() => return sync::session_rejected(),
        Err(e) => {
            tracing::warn!(profile = plan.to, error = %e, "Schlüssel nicht kopiert");
            failed.push((t.copy_failed_keys, e));
        }
    }
    if failed.is_empty() {
        let url = format!("{}?{}", scope.profiles_url(), outcome.query());
        return Redirect::to(&url).into_response();
    }
    // What failed is named, together with what was copied anyway.
    let what: Vec<&str> = failed.iter().map(|(w, _)| *w).collect();
    let (_, first) = failed.swap_remove(0);
    let (status, reason) = match first {
        SyncError::Rejected(409) => (StatusCode::CONFLICT, t.copy_conflict),
        e => sync::failure_parts(t, e),
    };
    let mut message = outcome.message(t, from_name, to_name, false);
    if !message.is_empty() {
        message.push(' ');
    }
    message.push_str(
        &t.copy_failed
            .replace("{what}", &what.join(", "))
            .replace("{reason}", reason),
    );
    profiles::profiles_page(state, lang, scope, status, Some(&message), None).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_survives_the_query() {
        let outcome = Outcome {
            from: 1,
            to: 3,
            devices: vec![Platform::Tv],
            skipped: vec![Platform::Mobile],
            keys: vec!["tmdb", "introdb"],
            kept: vec!["mdblist"],
            no_keys: false,
        };
        let query: CopyQuery = parse_query(&outcome.query());
        assert_eq!(Outcome::from_query(&query), Some(outcome));
    }

    #[test]
    fn unknown_parts_are_ignored() {
        let query = CopyQuery {
            von: Some("2".into()),
            nach: Some("1".into()),
            kopiert: Some("handy,tv,trakt,<b>,tmdb,tmdb".into()),
            fehlt: Some("pc".into()),
            behalten: Some("debrid:torbox".into()),
            keine: None,
        };
        let outcome = Outcome::from_query(&query).unwrap();
        assert_eq!(outcome.devices, [Platform::Tv, Platform::Mobile]);
        assert_eq!(outcome.keys, ["tmdb"]);
        assert!(outcome.skipped.is_empty() && outcome.kept.is_empty());
        assert_eq!(Outcome::from_query(&CopyQuery::default()), None);
    }

    #[test]
    fn messages_name_what_was_copied() {
        let t = Lang::De.texts();
        let outcome = Outcome {
            from: 1,
            to: 2,
            devices: vec![Platform::Tv, Platform::Mobile],
            ..Outcome::default()
        };
        assert_eq!(
            outcome.message(t, "Niklas", "Lea", true),
            "TV- und Handy-Einstellungen von Niklas nach Lea kopiert."
        );
        let nothing = Outcome {
            skipped: vec![Platform::Tv],
            ..Outcome::default()
        };
        assert!(
            nothing
                .message(t, "Niklas", "Lea", true)
                .starts_with(t.copy_nothing)
        );
    }

    fn parse_query(query: &str) -> CopyQuery {
        let pairs: std::collections::HashMap<String, String> =
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
        let get = |k: &str| pairs.get(k).cloned();
        CopyQuery {
            von: get("von"),
            nach: get("nach"),
            kopiert: get("kopiert"),
            fehlt: get("fehlt"),
            behalten: get("behalten"),
            keine: get("keine"),
        }
    }
}
