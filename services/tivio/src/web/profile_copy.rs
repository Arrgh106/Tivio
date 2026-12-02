//! "Einstellungen kopieren" on the profile page:
//! `POST /manage/profile/{index}/kopieren` copies settings of another
//! profile of the own account into profile `index` (the target).
//!
//! - Schlüssel: the access keys of the Services page (TMDB, MDBList, Anime
//!   Skip, IntroDB; never Trakt or other sign-ins) go from the source to the
//!   target's credential rows (`sync_push_provider_credentials`); without
//!   "überschreiben" only where the target has none. A key counts as present
//!   when it is a credential row or mirrored in either device's snapshot
//!   (both are read for that). Keys only the target has always stay. The
//!   keys are pushed first.
//! - TV / Handy: then the source's settings snapshot of that device
//!   (`sync_pull_profile_settings_blob`) is written to the target as a
//!   whole, guarded against the target's current `updated_at` (created when
//!   the target has none). A device the source has no snapshot for is
//!   skipped and named.
//!
//! Keys older apps mirror in a snapshot: without "Schlüssel" the copied
//! snapshot carries none. With it, a mirror (where the source or the target
//! had one) holds exactly the key that is the target's row afterwards: the
//! pushed one, or the target's own when it was kept or the push failed.
//! Before its snapshot is replaced, keys the target mirrors become
//! credential rows where it has none ([`Snapshot::replace`]), so none of the
//! target's keys is lost.
//!
//! Everything runs through the gateway with the signed-in user's token, so
//! only the own account's profiles can be read or written. The super-admin
//! has no such session: the route is `404` for it. Refused input is shown
//! at once (`400`/`422`); a copy that ran redirects to the profile page and
//! leaves its message in a one-time cookie ([`FLASH_COOKIE`]), signed for
//! the session and removed when shown: a reload neither copies again nor
//! shows the message again, and a link cannot forge one.

use axum::Form;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;

use super::profiles::{self, ProfileIndex, Scope};
use super::services::{key_definition, stored_key};
use super::settings::{KeyChange, Snapshot, push_keys};
use super::sync::{self, UserApi};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::session::{self, UserSession};
use crate::settings_schema::services::{self as service_schema, ServiceKey};
use crate::settings_schema::{self as schema, Credential, Platform};
use crate::sync_api::SyncError;

/// Copy order and the order in messages.
const DEVICES: [Platform; 2] = [Platform::Tv, Platform::Mobile];

/// The one-time message of a copy.
pub const FLASH_COOKIE: &str = "tivio_kopie";
/// Long enough for the redirect, short enough to never show up later.
const FLASH_MAX_AGE_SECS: i64 = 120;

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

// ---------------------------------------------------------------------------
// One-time message
// ---------------------------------------------------------------------------

/// The message of a copy for the profile page.
#[derive(Debug, PartialEq)]
pub enum Flash {
    Done(String),
    Failed(String),
}

fn flash_mac(key: &[u8; 32], session_id: &str, payload: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(b"copy-flash\0");
    mac.update(session_id.as_bytes());
    mac.update(b"\0");
    mac.update(payload.as_bytes());
    mac
}

/// `Set-Cookie` value carrying `flash` for the session `session_id`.
fn flash_cookie(key: &[u8; 32], session_id: &str, flash: &Flash) -> String {
    let (kind, text) = match flash {
        Flash::Done(text) => ("ok", text),
        Flash::Failed(text) => ("fehler", text),
    };
    let payload = URL_SAFE_NO_PAD.encode(json!({"art": kind, "text": text}).to_string());
    let tag = hex::encode(flash_mac(key, session_id, &payload).finalize().into_bytes());
    format!(
        "{FLASH_COOKIE}={payload}.{tag}; Max-Age={FLASH_MAX_AGE_SECS}; {}",
        session::COOKIE_FLAGS
    )
}

/// `Set-Cookie` value removing the message.
pub fn clear_flash() -> String {
    format!("{FLASH_COOKIE}=; Max-Age=0; {}", session::COOKIE_FLAGS)
}

/// Whether the request carries the message cookie at all (then the answer
/// removes it, valid or not).
pub fn has_flash(headers: &HeaderMap) -> bool {
    flash_value(headers).is_some()
}

fn flash_value(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(FLASH_COOKIE)?.strip_prefix('='))
        .filter(|v| !v.is_empty())
}

/// The message of a valid cookie of the session `session_id`; `None`
/// without one, or for a forged one or one of another session.
pub fn read_flash(headers: &HeaderMap, key: &[u8; 32], session_id: &str) -> Option<Flash> {
    let (payload, tag) = flash_value(headers)?.split_once('.')?;
    let tag = hex::decode(tag).ok()?;
    flash_mac(key, session_id, payload)
        .verify_slice(&tag)
        .ok()?;
    let json: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let text = json.get("text")?.as_str()?.to_owned();
    match json.get("art")?.as_str()? {
        "ok" => Some(Flash::Done(text)),
        "fehler" => Some(Flash::Failed(text)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// What a copy did.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    devices: Vec<Platform>,
    skipped: Vec<Platform>,
    keys: Vec<&'static str>,
    kept: Vec<&'static str>,
    no_keys: bool,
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

impl Outcome {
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

// ---------------------------------------------------------------------------
// Copying
// ---------------------------------------------------------------------------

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
    let (false, Some(UserSession(session)), Some(account)) =
        (scope.admin(), session, scope.account())
    else {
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
    let response = match run(t, &api, &plan, (name(from), name(to))).await {
        Ok(flash) => {
            let cookie = flash_cookie(&state.config.secret_key, &account.menu.session_id, &flash);
            let mut response = Redirect::to(&scope.profiles_url()).into_response();
            let value = HeaderValue::from_str(&cookie).expect("cookie is ASCII");
            response.headers_mut().append(header::SET_COOKIE, value);
            response
        }
        Err(RunError::SessionEnded) => sync::session_rejected(),
        Err(RunError::Read(e)) => profiles::rpc_failure(&state, lang, &scope, &api, e, None).await,
    };
    api.finish(response)
}

/// One device's snapshots.
struct Device {
    platform: Platform,
    source: Snapshot,
    target: Snapshot,
    /// Chosen in the form (otherwise only read for the keys).
    copy: bool,
}

/// The snapshots and credential rows a copy reads before writing anything.
struct Read {
    devices: Vec<Device>,
    /// Both profiles' credential rows (keys never leave these values).
    source_rows: Value,
    target_rows: Value,
}

async fn read(api: &UserApi<'_>, plan: &Plan) -> Result<Read, SyncError> {
    let mut devices = Vec::new();
    for platform in DEVICES {
        let copy = plan.devices.contains(&platform);
        // With keys both devices are read: a mirrored key counts too.
        if !copy && !plan.keys {
            continue;
        }
        let (source, target) = tokio::join!(
            Snapshot::pull(api, platform, plan.from),
            Snapshot::pull(api, platform, plan.to),
        );
        devices.push(Device {
            platform,
            source: source?,
            target: target?,
            copy,
        });
    }
    let (source_rows, target_rows) = if plan.keys {
        let pull = |profile: i16| {
            api.rpc::<Value>(
                "sync_pull_provider_credentials",
                json!({"p_profile_id": profile}),
            )
        };
        let (source, target) = tokio::join!(pull(plan.from), pull(plan.to));
        (source?, target?)
    } else {
        (Value::Null, Value::Null)
    };
    Ok(Read {
        devices,
        source_rows,
        target_rows,
    })
}

impl Read {
    /// The value of `key` in a profile: its credential row, else a key one
    /// of its snapshots still mirrors.
    fn value(
        &self,
        key: &ServiceKey,
        rows: &Value,
        snapshot: impl Fn(&Device) -> &Snapshot,
    ) -> Option<String> {
        let (credential, _) = key_definition(key);
        stored_key(rows, &credential.provider, &credential.field).or_else(|| {
            self.devices.iter().find_map(|d| {
                let c = key.credential(d.platform)?;
                schema::mirrored_credential(c, &snapshot(d).blob)
            })
        })
    }

    fn source_value(&self, key: &ServiceKey) -> Option<String> {
        self.value(key, &self.source_rows, |d| &d.source)
    }

    fn target_value(&self, key: &ServiceKey) -> Option<String> {
        self.value(key, &self.target_rows, |d| &d.target)
    }
}

/// The snapshot to write for the target: the source's; mirrored keys only
/// with "Schlüssel", each holding `effective` (the target's row afterwards)
/// where the source or the target mirrored it.
fn blob(plan: &Plan, device: &Device, effective: &dyn Fn(&ServiceKey) -> Option<String>) -> Value {
    let mut blob = device.source.blob.clone();
    for credential in &device.platform.schema().credentials {
        let template = schema::mirrored_entry(credential, &device.source.blob)
            .or_else(|| schema::mirrored_entry(credential, &device.target.blob));
        schema::remove_credential(credential, &mut blob);
        // Debrid is no longer offered: never mirrored.
        let Some(key) = service_schema::keys().find(|k| k.provider == credential.provider) else {
            continue;
        };
        if !plan.keys {
            continue;
        }
        if let (Some((path, mut entry)), Some(value)) = (template, effective(key)) {
            match entry.as_object_mut() {
                Some(object) if object.contains_key("value") => {
                    object.insert("value".to_owned(), json!(value));
                }
                _ => entry = json!({"type": "string", "value": value}),
            }
            schema::put_entry(&mut blob, path, entry);
        }
    }
    blob
}

enum RunError {
    /// Reading failed: nothing was written.
    Read(SyncError),
    SessionEnded,
}

/// Copies and returns the message; keys first, then the snapshots.
async fn run(
    t: &'static Texts,
    api: &UserApi<'_>,
    plan: &Plan,
    (from_name, to_name): (&str, &str),
) -> Result<Flash, RunError> {
    let read = read(api, plan).await.map_err(|e| match e {
        SyncError::Unauthorized if api.session_ended() => RunError::SessionEnded,
        e => RunError::Read(e),
    })?;
    let mut outcome = Outcome::default();
    let mut failed: Vec<(&'static str, &'static str)> = Vec::new();
    let mut fail = |what: &'static str, e: SyncError| {
        let reason = match e {
            SyncError::Rejected(409) => t.copy_conflict,
            e => sync::failure_parts(t, e).1,
        };
        failed.push((what, reason));
    };

    // Keys: what to push, then the push.
    let mut push: Vec<(&Credential, KeyChange)> = Vec::new();
    let mut pushing: Vec<&'static ServiceKey> = Vec::new();
    if plan.keys {
        for key in service_schema::keys() {
            let Some(value) = read.source_value(key) else {
                continue;
            };
            if !plan.overwrite && read.target_value(key).is_some() {
                outcome.kept.push(key.provider);
            } else {
                push.push((key_definition(key).0, KeyChange::Set(value)));
                pushing.push(key);
            }
        }
        outcome.no_keys = push.is_empty() && outcome.kept.is_empty();
    }
    let pushed = match push_keys(api, plan.to, &push).await {
        Ok(()) => true,
        Err(SyncError::Unauthorized) if api.session_ended() => {
            return Err(RunError::SessionEnded);
        }
        Err(e) => {
            tracing::warn!(profile = plan.to, error = %e, "Schlüssel nicht kopiert");
            fail(t.copy_failed_keys, e);
            false
        }
    };
    if pushed {
        outcome.keys = pushing.iter().map(|k| k.provider).collect();
    }
    // The target's row of a key afterwards.
    let effective = |key: &ServiceKey| {
        if pushed && pushing.iter().any(|k| k.provider == key.provider) {
            read.source_value(key)
        } else {
            read.target_value(key)
        }
    };

    for device in read.devices.iter().filter(|d| d.copy) {
        if !device.source.present {
            outcome.skipped.push(device.platform);
            continue;
        }
        let blob = blob(plan, device, &effective);
        match device
            .target
            .replace(api, plan.to, device.platform, blob)
            .await
        {
            Ok(()) => outcome.devices.push(device.platform),
            Err(SyncError::Unauthorized) if api.session_ended() => {
                return Err(RunError::SessionEnded);
            }
            Err(e) => {
                tracing::warn!(profile = plan.to, device = device.platform.rpc_name(), error = %e, "Einstellungen nicht kopiert");
                let what = match device.platform {
                    Platform::Tv => t.copy_what_tv,
                    Platform::Mobile => t.copy_what_mobile,
                };
                fail(what, e);
            }
        }
    }
    if failed.is_empty() {
        return Ok(Flash::Done(outcome.message(t, from_name, to_name, true)));
    }
    // Each failed part with its reason, together with what was copied.
    let mut message = outcome.message(t, from_name, to_name, false);
    if !message.is_empty() {
        message.push(' ');
    }
    let parts: Vec<String> = failed
        .iter()
        .map(|(what, reason)| {
            t.copy_failed_part
                .replace("{what}", what)
                .replace("{reason}", reason)
        })
        .collect();
    message.push_str(&t.copy_failed.replace("{parts}", &parts.join(" ")));
    Ok(Flash::Failed(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [3; 32];

    fn request_with(cookie: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let pair = cookie.split(';').next().unwrap();
        headers.insert(header::COOKIE, HeaderValue::from_str(pair).unwrap());
        headers
    }

    #[test]
    fn flash_is_bound_to_the_session() {
        let flash = Flash::Done("TV-Einstellungen von Niklas nach Lea kopiert.".to_owned());
        let cookie = flash_cookie(&KEY, "sitzung-a", &flash);
        assert!(cookie.contains("HttpOnly"), "{cookie}");
        let headers = request_with(&cookie);
        assert_eq!(read_flash(&headers, &KEY, "sitzung-a"), Some(flash));
        assert_eq!(read_flash(&headers, &KEY, "sitzung-b"), None);
        assert_eq!(read_flash(&headers, &[4; 32], "sitzung-a"), None);
        assert!(has_flash(&headers));
    }

    #[test]
    fn forged_flash_is_ignored() {
        let cookie = flash_cookie(&KEY, "s", &Flash::Failed("x".to_owned()));
        let value = cookie.split(';').next().unwrap();
        let (payload, tag) = value
            .strip_prefix("tivio_kopie=")
            .unwrap()
            .split_once('.')
            .unwrap();
        let other =
            URL_SAFE_NO_PAD.encode(json!({"art": "ok", "text": "Alles kopiert"}).to_string());
        for forged in [
            format!("tivio_kopie={other}.{tag}"),
            format!("tivio_kopie={payload}"),
            "tivio_kopie=kaputt.zz".to_owned(),
        ] {
            assert_eq!(
                read_flash(&request_with(&forged), &KEY, "s"),
                None,
                "{forged}"
            );
        }
    }

    #[test]
    fn messages_name_what_was_copied() {
        let t = Lang::De.texts();
        let outcome = Outcome {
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
}
