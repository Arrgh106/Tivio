//! `/manage/services`: integrations (TMDB, MDBList, Anime Skip, IntroDB) and
//! tracking (Trakt) of a profile, for TV and mobile at once
//! ([`crate::settings_schema::services`]).
//!
//! Both settings snapshots are read; each setting shows the mobile value (the
//! TV one when mobile does not know the setting or has no snapshot), marked
//! "nur TV" / "nur Handy" when only one device knows it and "TV weicht ab"
//! when TV stores something else. Saving writes a changed setting to every
//! device with a snapshot, translated with [`services::to_platform`] (a value
//! a device does not know leaves that device unchanged): one guarded push
//! per device with changes, mobile first, then TV, each with its own
//! `updated_at` (`stand_mobile`, `stand_tv`). A device without a snapshot is
//! left out and the page says so. A conflict on one device names it; the
//! other may already be written.
//!
//! Access keys are the profile's provider credentials, shared by all devices
//! (and TMDB's by Tivio itself): write-only, pushed once after the snapshots,
//! exactly as on the settings pages ([`super::settings`], whose form reading,
//! rows, key handling and writing this page shares). "Für alle Profile
//! übernehmen" (`alle=<provider>`) pushes the same key change to every other
//! profile of the account afterwards; without input it copies the key stored
//! in this profile. Only the credential rows of the other profiles change,
//! not their snapshots.
//!
//! A setting is shown only while its conditions hold: those of
//! `services.json` (on other settings of the page) and those of the
//! devices' definitions (`visible_when` in `tv.json` / `mobile.json`, on a
//! device path). A device condition on a setting of this page is read from
//! that setting as the form shows it, so it follows the form live; one on a
//! setting edited elsewhere is read from that device's snapshot. A setting
//! both devices know is shown while the conditions of either device hold:
//! it is written to both, so hiding it because one device would hide it
//! would leave the other device's value out of reach. Hidden settings stay
//! in the form, unchanged they change nothing.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::layout::{self, Nav};
use super::settings::{
    CategoryTab, Cond, CredentialRows, FieldView, GroupView, KeyChange, PartView, Row, Shown,
    ShownOption, Snapshot, Submitted, column_split, credential_rows, field_view, key_change,
    message, push_keys, reapplied, submitted_change, user_changed,
};
use super::sync::{self, SyncPage, SyncRequest, UserApi};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::settings_schema::services::{
    self, Item, Mark, Section, ServiceGroup, ServiceKey, ServiceSetting,
};
use crate::settings_schema::{self as schema, CondOp, Credential, Field, Kind, Platform};
use crate::sync_api::SyncError;

const BASE: &str = "/manage/services";
/// Write order: mobile first, then TV.
const DEVICES: [Platform; 2] = [Platform::Mobile, Platform::Tv];

pub fn routes() -> Router<AppState> {
    Router::new().route(
        BASE,
        get(|req, Query(view)| show(req, view))
            .post(|req, Query(view), Form(form)| save(req, view, form)),
    )
}

/// What the URL selects besides the profile.
#[derive(Debug, Default, Deserialize)]
struct View {
    #[serde(default)]
    kategorie: Option<String>,
    #[serde(default)]
    gespeichert: Option<String>,
}

impl View {
    /// The selected category; an unknown one shows the first.
    fn section(&self) -> &'static (Section, Vec<services::ServiceGroup>) {
        let sections = services::sections();
        sections
            .iter()
            .find(|(s, _)| Some(s.id()) == self.kategorie.as_deref())
            .unwrap_or(&sections[0])
    }
}

/// The `updated_at` of both snapshots a form was rendered from.
struct Stands {
    tv: String,
    mobile: String,
}

impl Stands {
    fn read(form: &[(String, String)]) -> Stands {
        let field = |name: &str| {
            form.iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.trim().to_owned())
                .unwrap_or_default()
        };
        Stands {
            tv: field("stand_tv"),
            mobile: field("stand_mobile"),
        }
    }

    fn get(&self, platform: Platform) -> &str {
        match platform {
            Platform::Tv => &self.tv,
            Platform::Mobile => &self.mobile,
        }
    }
}

fn items() -> impl Iterator<Item = &'static Item> {
    services::sections()
        .iter()
        .flat_map(|(_, groups)| groups.iter())
        .flat_map(|g| g.items.iter())
}

/// The setting shown under the form name `id`.
fn setting(id: &str) -> Option<&'static ServiceSetting> {
    items().find_map(|i| match i {
        Item::Setting(s) if s.id == id => Some(s),
        _ => None,
    })
}

/// The setting whose field on `platform` has `path`.
fn setting_at(platform: Platform, path: &str) -> Option<&'static ServiceSetting> {
    items().find_map(|i| match i {
        Item::Setting(s) if s.field(platform).is_some_and(|f| f.path == path) => Some(s),
        _ => None,
    })
}

/// The access key shown under the form name `provider`.
fn key(provider: &str) -> Option<&'static ServiceKey> {
    items().find_map(|i| match i {
        Item::Key(k) if k.provider == provider => Some(k),
        _ => None,
    })
}

/// An access key to apply to every other profile ("Für alle Profile
/// übernehmen"): the change made in this form, or the key stored here.
enum AllProfiles {
    Change(&'static Credential, KeyChange),
    Stored(&'static Credential, &'static ServiceKey),
}

/// The non-empty value of `field` in the credential row of `provider`
/// (`sync_pull_provider_credentials` rows). Never logged.
pub(super) fn stored_key(rows: &Value, provider: &str, field: &str) -> Option<String> {
    rows.as_array()?
        .iter()
        .find(|row| {
            row.get("provider")
                .and_then(Value::as_str)
                .is_some_and(|p| p.trim().eq_ignore_ascii_case(provider))
        })?
        .get("credential_json")?
        .get(field)?
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// The credential of `key` and the field its input is shown as: mobile's
/// definition, TV's when mobile has none.
pub(super) fn key_definition(key: &ServiceKey) -> (&'static Credential, &'static Field) {
    DEVICES
        .iter()
        .find_map(|p| {
            let credential = key.credential(*p)?;
            Some((credential, p.schema().field(&credential.path)?))
        })
        .expect("services.json: every key has a field on one device")
}

async fn show(req: SyncRequest, view: View) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api).await {
        Ok(ctx) => {
            let notice = view.gespeichert.is_some().then_some(ctx.t().settings_saved);
            let stands = ctx.stands();
            ctx.render(&view, StatusCode::OK, &Shown::Stored, &stands, notice, None)
                .await
        }
        Err(response) => *response,
    };
    api.finish(response)
}

async fn save(req: SyncRequest, view: View, form: Vec<(String, String)>) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api).await {
        Ok(ctx) => {
            let stands = Stands::read(&form);
            ctx.save(&view, Submitted::read(form), stands).await
        }
        Err(response) => *response,
    };
    api.finish(response)
}

/// The page frame and both snapshots as read right now.
struct Ctx<'a> {
    page: SyncPage<'a>,
    tv: Snapshot,
    mobile: Snapshot,
}

impl<'a> Ctx<'a> {
    async fn load(req: &'a SyncRequest, api: &'a UserApi<'a>) -> Result<Ctx<'a>, Box<Response>> {
        let t = req.lang.texts();
        let page = SyncPage::load(req, api, Nav::Services, t.nav_services).await?;
        let (tv, mobile) = tokio::join!(
            Snapshot::pull(api, Platform::Tv, page.profil),
            Snapshot::pull(api, Platform::Mobile, page.profil),
        );
        let fail = |e| Box::new(page.fail(e));
        let tv = tv.map_err(fail)?;
        let mobile = mobile.map_err(fail)?;
        Ok(Ctx { page, tv, mobile })
    }

    fn t(&self) -> &'static Texts {
        self.page.t()
    }

    fn lang(&self) -> Lang {
        self.page.lang
    }

    fn snapshot(&self, platform: Platform) -> &Snapshot {
        match platform {
            Platform::Tv => &self.tv,
            Platform::Mobile => &self.mobile,
        }
    }

    fn stands(&self) -> Stands {
        Stands {
            tv: self.tv.stand.clone(),
            mobile: self.mobile.stand.clone(),
        }
    }

    fn view_url(&self, section: Section, saved: bool) -> String {
        let mut url = format!(
            "{BASE}?profil={}&kategorie={}",
            self.page.profil,
            section.id()
        );
        if saved {
            url.push_str("&gespeichert=1");
        }
        url
    }

    /// The stored value of `s` on `platform` (default when not stored).
    fn stored(&self, s: &ServiceSetting, platform: Platform) -> Option<Value> {
        let field = s.field(platform)?;
        Some(schema::current(
            platform.schema(),
            field,
            &self.snapshot(platform).blob,
        ))
    }

    /// The value shown for `s`, in the form of [`ServiceSetting::shown_field`]:
    /// the mobile one; the TV one (translated) when mobile does not know the
    /// setting or has no snapshot while TV has one.
    fn shown_value(&self, s: &ServiceSetting) -> Value {
        let from_tv =
            s.tv.is_some() && (s.mobile.is_none() || (!self.mobile.present && self.tv.present));
        if !from_tv {
            return self
                .stored(s, Platform::Mobile)
                .expect("a setting not read from TV has a mobile field");
        }
        let tv = self
            .stored(s, Platform::Tv)
            .expect("checked: TV field exists");
        match s.mobile {
            Some(_) => services::to_platform(s, Platform::Mobile, &tv).unwrap_or(tv),
            None => tv,
        }
    }

    /// "nur TV", "nur Handy" or "TV weicht ab".
    fn badge(&self, s: &ServiceSetting) -> Option<&'static str> {
        let t = self.t();
        match (s.tv, s.mobile) {
            (Some(_), None) => Some(t.services_tv_only),
            (None, Some(_)) => Some(t.services_phone_only),
            (Some(tv), Some(_)) if self.tv.present && self.mobile.present => {
                let mobile = self.stored(s, Platform::Mobile)?;
                let stored_tv = self.stored(s, Platform::Tv)?;
                let differs = match services::to_platform(s, Platform::Tv, &mobile) {
                    Some(v) => !schema::same(tv, &v, &stored_tv),
                    None => true,
                };
                differs.then_some(t.services_tv_differs)
            }
            _ => None,
        }
    }

    /// The value the form shows for `s`: the submitted one when the form
    /// had it, otherwise [`Self::shown_value`].
    fn form_value(&self, s: &ServiceSetting, shown: &Shown) -> Value {
        if let Shown::Submitted(submitted, _) = shown
            && submitted.has(s.id)
        {
            let inputs = submitted.inputs(s.id);
            return match s.shown_field().kind {
                Kind::Bool => json!(inputs.contains(&"1")),
                _ => json!(inputs.last().copied().unwrap_or("")),
            };
        }
        self.shown_value(s)
    }

    /// The conditions of `item` (see the module documentation); `in_form`:
    /// the settings in the form.
    fn conditions(&self, item: &Item, shown: &Shown, in_form: &HashSet<&str>) -> Vec<Vec<Cond>> {
        let on = |s: &ServiceSetting, op: CondOp, value: Option<String>| {
            let current = self.form_value(s, shown);
            if in_form.contains(s.id) {
                Cond::Live {
                    name: s.id.to_owned(),
                    op,
                    value,
                    shown: current,
                }
            } else {
                Cond::Fixed(schema::holds(op, value.as_deref(), &current))
            }
        };
        // A setting edited elsewhere: read from that device's snapshot.
        let elsewhere = |p: Platform, c: &schema::Condition| {
            let blob = &self.snapshot(p).blob;
            let value = match p.schema().field(&c.path) {
                Some(f) => schema::current(p.schema(), f, blob),
                None => {
                    schema::stored(p.schema(), &c.path, blob).unwrap_or_else(|| c.default.clone())
                }
            };
            Cond::Fixed(schema::holds(c.op, c.value.as_deref(), &value))
        };
        item_conditions(item, on, elsewhere)
    }

    fn group_view(
        &self,
        group: &'static ServiceGroup,
        shown: &Shown,
        keys: &CredentialRows,
        in_form: &HashSet<&str>,
    ) -> GroupView {
        group_card(group, self.lang(), true, |item| {
            let mut view = self.row(item, shown, keys);
            view.set_visibility(self.conditions(item, shown, in_form));
            view
        })
    }

    fn row(&self, item: &'static Item, shown: &Shown, keys: &CredentialRows) -> FieldView {
        let (t, lang) = (self.t(), self.lang());
        let row = match item {
            Item::Setting(s) => {
                let field = s.shown_field();
                Row {
                    field,
                    name: s.id,
                    current: self.shown_value(s),
                    options: s
                        .choices()
                        .into_iter()
                        .map(|choice| ShownOption {
                            label: choice.label(lang).to_owned(),
                            choice,
                        })
                        .collect(),
                    secret_stored: false,
                    note: field.note(lang),
                    badge: self.badge(s),
                    all_profiles: false,
                    all_checked: false,
                }
            }
            Item::Key(k) => {
                let (_, field) = key_definition(k);
                // A credential row or a key still mirrored in a snapshot.
                let stored = DEVICES.iter().any(|p| {
                    k.credential(*p).is_some_and(|c| {
                        keys.has(c)
                            || schema::mirrored_credential(c, &self.snapshot(*p).blob).is_some()
                    })
                });
                Row {
                    field,
                    name: k.provider,
                    current: json!(""),
                    options: Vec::new(),
                    secret_stored: stored,
                    note: if k.tmdb_note {
                        Some(t.services_tmdb_note)
                    } else {
                        field.note(lang)
                    },
                    // TMDB's key has its own note; IntroDB's only the
                    // phone uses.
                    badge: match (k.tmdb_note, k.credential(Platform::Tv)) {
                        (false, None) => Some(t.services_phone_only),
                        _ => None,
                    },
                    // Only offered when the account has other profiles.
                    all_profiles: self.page.profiles.len() > 1,
                    all_checked: matches!(shown, Shown::Submitted(s, _)
                        if s.all_profiles.iter().any(|a| a == k.provider)),
                }
            }
        };
        field_view(row, shown, t, lang)
    }

    async fn save(self, view: &View, submitted: Submitted, stands: Stands) -> Response {
        let (t, lang) = (self.t(), self.lang());
        if submitted.action == "uebernehmen" {
            return self.reapply(view, submitted).await;
        }
        // Per device in `DEVICES` order.
        let mut changes: [Vec<(&Field, Value)>; 2] = [Vec::new(), Vec::new()];
        let mut keys: Vec<(&Credential, KeyChange)> = Vec::new();
        // Keys to apply to every other profile of the account too.
        let mut all_profiles: Vec<AllProfiles> = Vec::new();
        let mut errors = HashMap::new();
        // The user changed a setting (even one every device already holds).
        let mut user_changes = false;
        // A changed setting reaches at least one device with a snapshot
        // (written there or already held).
        let mut landed = false;
        for name in &submitted.fields {
            if let Some(k) = key(name) {
                let (credential, _) = key_definition(k);
                if !credential.editable {
                    continue;
                }
                let everywhere = submitted.all_profiles.iter().any(|a| a == name);
                match key_change(&submitted, name) {
                    Ok(Some(change)) => {
                        if everywhere {
                            all_profiles.push(AllProfiles::Change(credential, change.clone()));
                        }
                        keys.push((credential, change));
                    }
                    // Nothing entered: the stored key goes to all profiles.
                    Ok(None) if everywhere => all_profiles.push(AllProfiles::Stored(credential, k)),
                    Ok(None) => {}
                    Err(e) => {
                        errors.insert(name.clone(), message(t, lang, &e));
                    }
                }
                continue;
            }
            let Some(s) = setting(name) else {
                continue;
            };
            let field = s.shown_field();
            if field.readonly {
                continue;
            }
            let inputs = submitted.inputs(name);
            // What the user changed in the form counts, not only what differs
            // from the shown value: after a partial write (one device saved,
            // the other refused) the shown value may already be the new one
            // while the other device still needs it. Without the values the
            // form was rendered with, compare with the shown value.
            let parsed = match submitted.originals(name) {
                Some(originals) if !user_changed(field, &inputs, &originals) => Ok(None),
                Some(_) => schema::parse(field, &s.choices(), &inputs).map(Some),
                None => {
                    let current = self.shown_value(s);
                    submitted_change(field, &inputs, &current, lang, || s.choices())
                }
            };
            let value = match parsed {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(e) => {
                    errors.insert(name.clone(), message(t, lang, &e));
                    continue;
                }
            };
            user_changes = true;
            for (i, platform) in DEVICES.into_iter().enumerate() {
                if !self.snapshot(platform).present {
                    continue;
                }
                let (Some(target), Some(new), Some(stored)) = (
                    s.field(platform),
                    services::to_platform(s, platform, &value),
                    self.stored(s, platform),
                ) else {
                    continue;
                };
                if target.readonly {
                    continue;
                }
                landed = true;
                if !schema::same(target, &new, &stored) {
                    changes[i].push((target, new));
                }
            }
        }
        let section = view.section().0;
        if !errors.is_empty() {
            let shown = Shown::Submitted(Box::new(submitted), errors);
            return self
                .render(
                    view,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &shown,
                    &stands,
                    None,
                    Some(t.settings_invalid),
                )
                .await;
        }
        if !user_changes && keys.is_empty() && all_profiles.is_empty() {
            return Redirect::to(&self.view_url(section, false)).into_response();
        }
        if !landed && user_changes && keys.is_empty() {
            // Changed, but no device with a snapshot takes it (none has
            // one yet, or only the other knows the setting): nothing is
            // saved; the page shows which device has no snapshot.
            let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
            return self
                .render(
                    view,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &shown,
                    &stands,
                    None,
                    Some(t.services_nothing_saved),
                )
                .await;
        }
        // The keys for the other profiles, before anything is written: a copy
        // of the key stored here needs one to be stored.
        let elsewhere = match self.keys_for_all_profiles(all_profiles).await {
            Ok(Ok(elsewhere)) => elsewhere,
            Ok(Err(missing)) => {
                let errors = missing
                    .into_iter()
                    .map(|name| (name.to_owned(), t.services_key_nothing_stored.to_owned()))
                    .collect();
                let shown = Shown::Submitted(Box::new(submitted), errors);
                return self
                    .render(
                        view,
                        StatusCode::UNPROCESSABLE_ENTITY,
                        &shown,
                        &stands,
                        None,
                        Some(t.settings_invalid),
                    )
                    .await;
            }
            Err(e) => return self.failed(view, submitted, &stands, e, None).await,
        };
        let api = self.page.api;
        let profil = self.page.profil;
        let touched: Vec<&str> = keys.iter().map(|(c, _)| c.provider.as_str()).collect();
        let mut conflicts = Vec::new();
        // Devices whose setting changes are written.
        let mut written = Vec::new();
        for (i, platform) in DEVICES.into_iter().enumerate() {
            let snapshot = self.snapshot(platform);
            // With changed keys, keys an older app still mirrors in a
            // snapshot are moved out of it, as the dashboard does on save.
            let mirrored = !keys.is_empty()
                && snapshot.present
                && schema::has_credentials(platform.schema(), &snapshot.blob);
            // Only moving mirrored keys out, no setting of this device.
            let strip_only = changes[i].is_empty();
            if strip_only && !mirrored {
                continue;
            }
            // The form was rendered from an older state: like a refused push.
            // (Only moving mirrored keys out writes nothing the user saw.)
            if !strip_only && stands.get(platform) != snapshot.stand {
                conflicts.push(platform);
                continue;
            }
            match snapshot
                .write(api, profil, platform, &changes[i], &touched)
                .await
            {
                Ok(()) if strip_only => {}
                Ok(()) => written.push(platform),
                // An app wrote the snapshot meanwhile: its mirror stays
                // for now; the keys themselves are still saved.
                Err(SyncError::Rejected(409)) if strip_only => {}
                Err(SyncError::Rejected(409)) => conflicts.push(platform),
                Err(e) => {
                    // After another device was written: say which one is
                    // missing and which one is saved.
                    let partial = match written.first() {
                        Some(saved) if !strip_only => Some((platform, *saved)),
                        _ => None,
                    };
                    return self.failed(view, submitted, &stands, e, partial).await;
                }
            }
        }
        if !conflicts.is_empty() {
            let devices = match conflicts.as_slice() {
                [one] => device_name(t, *one),
                _ => t.services_devices_both,
            };
            let error = t.services_conflict.replace("{devices}", devices);
            let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
            return self
                .render(
                    view,
                    StatusCode::CONFLICT,
                    &shown,
                    &stands,
                    None,
                    Some(&error),
                )
                .await;
        }
        if let Err(e) = push_keys(api, profil, &keys).await {
            return self.failed(view, submitted, &stands, e, None).await;
        }
        if !elsewhere.is_empty() {
            let mut missed = Vec::new();
            for other in self.page.profiles.iter().filter(|p| p.index != profil) {
                match push_keys(api, other.index, &elsewhere).await {
                    Ok(()) => {}
                    Err(SyncError::Unauthorized) if api.session_ended() => {
                        return sync::session_rejected();
                    }
                    Err(e) => {
                        tracing::warn!(profile = other.index, error = %e, "Services: Schlüssel nicht in alle Profile übernommen");
                        missed.push(other.name.as_str());
                    }
                }
            }
            if !missed.is_empty() {
                let error = t
                    .services_keys_all_failed
                    .replace("{profiles}", &missed.join(", "));
                return self
                    .render(
                        view,
                        StatusCode::BAD_GATEWAY,
                        &Shown::Stored,
                        &stands,
                        None,
                        Some(&error),
                    )
                    .await;
            }
        }
        Redirect::to(&self.view_url(section, true)).into_response()
    }

    /// The key changes for the other profiles: a change made here as it is,
    /// "the stored key" as its current value in this profile (credential
    /// row, else a key an older app still mirrors in a snapshot). `Err`
    /// names the keys to copy that are stored nowhere here.
    async fn keys_for_all_profiles(
        &self,
        requested: Vec<AllProfiles>,
    ) -> Result<Result<Vec<(&'static Credential, KeyChange)>, Vec<&'static str>>, SyncError> {
        let mut out = Vec::new();
        let mut missing = Vec::new();
        let mut rows: Option<Value> = None;
        for request in requested {
            match request {
                AllProfiles::Change(credential, change) => out.push((credential, change)),
                AllProfiles::Stored(credential, key) => {
                    if rows.is_none() {
                        rows = Some(
                            self.page
                                .api
                                .rpc(
                                    "sync_pull_provider_credentials",
                                    json!({"p_profile_id": self.page.profil}),
                                )
                                .await?,
                        );
                    }
                    let from_row = rows
                        .as_ref()
                        .and_then(|rows| stored_key(rows, &credential.provider, &credential.field));
                    let from_snapshot = || {
                        DEVICES.iter().find_map(|p| {
                            let c = key.credential(*p)?;
                            schema::mirrored_credential(c, &self.snapshot(*p).blob)
                        })
                    };
                    match from_row.or_else(from_snapshot) {
                        Some(value) => out.push((credential, KeyChange::Set(value))),
                        None => missing.push(key.provider),
                    }
                }
            }
        }
        Ok(if missing.is_empty() {
            Ok(out)
        } else {
            Err(missing)
        })
    }

    /// A write failed (not a conflict): the form again with the message.
    /// `partial` is (missing, saved) when another device was already
    /// written.
    async fn failed(
        &self,
        view: &View,
        submitted: Submitted,
        stands: &Stands,
        error: SyncError,
        partial: Option<(Platform, Platform)>,
    ) -> Response {
        if matches!(error, SyncError::Unauthorized) && self.page.api.session_ended() {
            return sync::session_rejected();
        }
        let t = self.t();
        let (status, reason) = sync::failure_parts(t, error);
        let message = match partial {
            Some((missing, saved)) => t
                .services_partial_failure
                .replace("{reason}", reason)
                .replace("{missing}", device_name(t, missing))
                .replace("{saved}", device_name(t, saved)),
            None => reason.to_owned(),
        };
        let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
        self.render(view, status, &shown, stands, None, Some(&message))
            .await
    }

    /// After a conflict: the user's changes on the current states, for
    /// review; nothing is saved, access keys must be entered again. The
    /// changed settings keep the values the old form showed (`o:`): one
    /// device may already hold the new value, the other still needs it.
    async fn reapply(self, view: &View, submitted: Submitted) -> Response {
        let mut fresh = reapplied(&submitted, |name| setting(name).map(|s| s.shown_field()));
        for name in &fresh.fields {
            if let Some(originals) = submitted.originals.get(name) {
                fresh.originals.insert(name.clone(), originals.clone());
            }
        }
        let shown = Shown::Submitted(Box::new(fresh), HashMap::new());
        let stands = self.stands();
        self.render(
            view,
            StatusCode::OK,
            &shown,
            &stands,
            Some(self.t().settings_reapplied),
            None,
        )
        .await
    }

    async fn render(
        &self,
        view: &View,
        status: StatusCode,
        shown: &Shown,
        stands: &Stands,
        notice: Option<&str>,
        error: Option<&str>,
    ) -> Response {
        let t = self.t();
        let (active, groups) = view.section();
        let needs_keys = groups
            .iter()
            .flat_map(|g| g.items.iter())
            .any(|i| matches!(i, Item::Key(_)));
        let keys = if needs_keys {
            // Only for "hinterlegt"/"Nicht gesetzt": a failure shows what
            // the snapshots mirror.
            credential_rows(self.page.api, self.page.profil)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "Zugangsschlüssel nicht lesbar");
                    CredentialRows::default()
                })
        } else {
            CredentialRows::default()
        };
        let in_form: HashSet<&str> = groups
            .iter()
            .flat_map(|g| g.items.iter())
            .filter_map(|i| match i {
                Item::Setting(s) => Some(s.id),
                Item::Key(_) => None,
            })
            .collect();
        let groups: Vec<GroupView> = groups
            .iter()
            .map(|g| self.group_view(g, shown, &keys, &in_form))
            .collect();
        let split = column_split(&groups);
        let profil = self.page.profil;
        let categories = services::sections()
            .iter()
            .map(|(s, _)| CategoryTab {
                href: format!("{BASE}?profil={profil}&kategorie={}", s.id()),
                label: match s {
                    Section::Integrations => t.services_integrations,
                    Section::Tracking => t.services_tracking,
                },
                active: s == active,
            })
            .collect();
        let missing = DEVICES
            .iter()
            .filter(|p| !self.snapshot(**p).present)
            .map(|p| match p {
                Platform::Tv => t.services_no_snapshot_tv,
                Platform::Mobile => t.services_no_snapshot_mobile,
            })
            .collect();
        let reload = self.view_url(*active, false);
        let body = layout::render(&ServicesTemplate {
            t,
            csrf: &self.page.account.csrf,
            title: self.page.title,
            subtitle: t
                .services_subtitle
                .replace("{name}", &self.page.profile().name),
            categories,
            groups,
            split,
            missing,
            static_prefix: super::STATIC_PREFIX,
            asset_version: super::asset_version(),
            action: reload.clone(),
            reload,
            edited: matches!(shown, Shown::Submitted(..)),
            conflict: status == StatusCode::CONFLICT,
            stand_tv: &stands.tv,
            stand_mobile: &stands.mobile,
            notice,
            error,
        });
        self.page.frame(status, body)
    }
}

/// The conditions of `item`, one alternative per device that knows it (see
/// the module documentation): those of `services.json` and those of the
/// device's field. `on` makes the condition on a setting of this page
/// (`op`, `value` in the form of its [`ServiceSetting::shown_field`]),
/// `elsewhere` one on a device path no setting of this page has.
pub(super) fn item_conditions(
    item: &Item,
    on: impl Fn(&'static ServiceSetting, CondOp, Option<String>) -> Cond,
    elsewhere: impl Fn(Platform, &schema::Condition) -> Cond,
) -> Vec<Vec<Cond>> {
    let own: Vec<Cond> = match item {
        Item::Setting(s) => s
            .visible_when
            .iter()
            .filter_map(|c| setting(&c.id).map(|t| on(t, c.op, c.value.clone())))
            .collect(),
        Item::Key(_) => Vec::new(),
    };
    let fields = DEVICES.iter().filter_map(|p| {
        let field = match item {
            Item::Setting(s) => s.field(*p),
            Item::Key(k) => k.credential(*p).and_then(|c| p.schema().field(&c.path)),
        };
        field.map(|f| (*p, f))
    });
    fields
        .map(|(p, field)| {
            let mut all = own.clone();
            for c in &field.visible_when {
                all.push(match setting_at(p, &c.path) {
                    Some(t) => {
                        // The form shows `t` as its shown field: compare
                        // with the value in that form.
                        let value = match &c.value {
                            Some(v) if p != t.shown_platform() => Some(
                                services::to_platform(t, t.shown_platform(), &json!(v))
                                    .map_or_else(|| v.clone(), |x| schema::scalar_text(&x)),
                            ),
                            other => other.clone(),
                        };
                        on(t, c.op, value)
                    }
                    None => elsewhere(p, c),
                });
            }
            all
        })
        .collect()
}

/// A group as a card: subsections start at an item with a subheading and
/// where tick tiles begin or end. `row` gives the view of an item, its
/// visibility set; with `tiles`, on/off settings marked compact are tick
/// tiles.
pub(super) fn group_card(
    group: &'static ServiceGroup,
    lang: Lang,
    tiles: bool,
    mut row: impl FnMut(&'static Item) -> FieldView,
) -> GroupView {
    let mut parts = Vec::new();
    let mut part: Option<(Option<&'static str>, bool, Vec<FieldView>)> = None;
    for item in &group.items {
        let look = item.look();
        let compact = tiles && look.compact;
        let mut view = row(item);
        view.compact = compact;
        let heading = look.subheading(lang);
        let continues = heading.is_none()
            && part
                .as_ref()
                .is_some_and(|(_, part_compact, _)| *part_compact == compact);
        match &mut part {
            Some((_, _, fields)) if continues => fields.push(view),
            _ => {
                if let Some((label, compact, fields)) = part.take() {
                    parts.push(PartView::new(label, compact, fields));
                }
                part = Some((heading, compact, vec![view]));
            }
        }
    }
    if let Some((label, compact, fields)) = part {
        parts.push(PartView::new(label, compact, fields));
    }
    let mut view = GroupView::new(group.label(lang), group.help(lang), parts);
    match group.mark {
        Mark::Logo(svg) => view.logo = Some(svg),
        Mark::Icon(svg) => view.icon = Some(svg),
        Mark::Image(file) => {
            view.image = Some(format!(
                "{}/logos/{file}?v={}",
                super::STATIC_PREFIX,
                super::asset_version()
            ));
        }
        Mark::Monogram(letters) => view.monogram = Some(letters),
    }
    view
}

/// The device's name in messages.
fn device_name(t: &'static Texts, platform: Platform) -> &'static str {
    match platform {
        Platform::Tv => t.services_device_tv,
        Platform::Mobile => t.services_device_mobile,
    }
}

#[derive(Template)]
#[template(path = "services.html")]
struct ServicesTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    title: &'a str,
    subtitle: String,
    categories: Vec<CategoryTab>,
    groups: Vec<GroupView>,
    /// The first `split` groups form the first column on wide screens.
    split: usize,
    /// Hints for devices without a snapshot.
    missing: Vec<&'static str>,
    static_prefix: &'static str,
    asset_version: &'static str,
    action: String,
    reload: String,
    /// The form shows submitted values (refused save).
    edited: bool,
    /// A conflict: offer to apply the changes onto the new state.
    conflict: bool,
    stand_tv: &'a str,
    stand_mobile: &'a str,
    notice: Option<&'a str>,
    error: Option<&'a str>,
}
