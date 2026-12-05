//! `/manage/tracking` under the sync data: the tracking options (Trakt) of a
//! profile, for TV and mobile at once (section `tracking` of
//! [`crate::settings_schema::services`]). The integrations of that schema
//! and their access keys are Root's ([`super::admin_integrations`]);
//! `/manage/services`, the page both shared before, redirects here (Root,
//! which has no account, to its start page).
//!
//! Both settings snapshots are read; each setting shows the mobile value (the
//! TV one when mobile does not know the setting or has no snapshot), marked
//! "nur TV" / "nur Handy" when only one device knows it and "TV weicht ab"
//! when TV stores something else. Saving writes a changed setting to every
//! device with a snapshot, translated with [`services::to_platform`] (a value
//! a device does not know leaves that device unchanged): one guarded push
//! per device with changes, mobile first, then TV, each with its own
//! `updated_at` (`stand_mobile`, `stand_tv`). A device without a snapshot is
//! left out and the page says so. When an app saved a device's snapshot
//! while the page was open, only the user's changes go onto its current
//! state, tried up to [`super::settings::SAVE_ATTEMPTS`] times ([`ConflictRetry`]); after
//! that the conflict names the device, and the other may already be
//! written.
//!
//! A setting is shown only while its conditions hold
//! ([`item_conditions`]): those of `services.json` (on other settings of the
//! page) and those of the devices' definitions (`visible_when` in `tv.json`
//! / `mobile.json`, on a device path). A device condition on a setting of
//! this page is read from that setting as the form shows it, so it follows
//! the form live; one on a setting edited elsewhere is read from that
//! device's snapshot. A setting both devices know is shown while the
//! conditions of either device hold: it is written to both, so hiding it
//! because one device would hide it would leave the other device's value out
//! of reach. Hidden settings stay in the form, unchanged they change nothing.

use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ROOT_HOME;
use super::layout::{self, Nav};
use super::service_cards::{DEVICES, group_card, item_conditions};
use super::settings::{
    Cond, ConflictRetry, FieldView, GroupView, KEPT_QUERY, Row, Shown, ShownOption, Snapshot,
    Submitted, column_split, field_view, message, reapplied, saved_notice, submitted_change,
    tells_changes, user_changed,
};
use super::sync::{self, SyncPage, SyncRequest, UserApi};
use crate::AppState;
use crate::i18n::{Lang, Texts};
use crate::session::RootSession;
use crate::settings_schema::services::{self, Item, Section, ServiceGroup, ServiceSetting};
use crate::settings_schema::{self as schema, CondOp, Field, Kind, Platform};
use crate::sync_api::SyncError;

const BASE: &str = "/manage/tracking";
/// The page before: integrations and tracking together.
const OLD_BASE: &str = "/manage/services";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            BASE,
            get(|req, Query(view)| show(req, view))
                .post(|req, Query(view), Form(form)| save(req, view, form)),
        )
        .route(OLD_BASE, get(moved).post(moved))
}

/// `/manage/services` → `/manage/tracking`, keeping a readable `profil`
/// (anything else of the old page, like `kategorie`, is dropped; a form
/// posted there is not saved). Root goes to [`ROOT_HOME`]: the tracking
/// page is an account's.
async fn moved(root: Option<RootSession>, Query(query): Query<Vec<(String, String)>>) -> Redirect {
    if root.is_some() {
        return Redirect::to(ROOT_HOME);
    }
    let profil = query
        .iter()
        .find(|(name, _)| name == "profil")
        .and_then(|(_, value)| value.trim().parse::<i16>().ok());
    match profil {
        Some(profil) => Redirect::to(&format!("{BASE}?profil={profil}")),
        None => Redirect::to(BASE),
    }
}

/// What the URL selects besides the profile.
#[derive(Debug, Default, Deserialize)]
struct View {
    #[serde(default)]
    gespeichert: Option<String>,
    /// Saved onto a state an app had changed meanwhile ([`KEPT_QUERY`]).
    #[serde(default)]
    beibehalten: Option<String>,
}

/// The groups of the tracking section.
fn groups() -> &'static [ServiceGroup] {
    services::sections()
        .iter()
        .find(|(s, _)| *s == Section::Tracking)
        .map(|(_, groups)| groups.as_slice())
        .expect("services.json: a tracking section")
}

/// The setting of this page shown under the form name `id`.
fn tracking_setting(id: &str) -> Option<&'static ServiceSetting> {
    groups()
        .iter()
        .flat_map(|g| g.items.iter())
        .find_map(|i| match i {
            Item::Setting(s) if s.id == id => Some(s),
            _ => None,
        })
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

async fn show(req: SyncRequest, view: View) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api).await {
        Ok(ctx) => {
            let notice = view
                .gespeichert
                .is_some()
                .then(|| saved_notice(ctx.t(), view.beibehalten.is_some()));
            let stands = ctx.stands();
            ctx.render(StatusCode::OK, &Shown::Stored, &stands, notice, None)
        }
        Err(response) => *response,
    };
    api.finish(response)
}

async fn save(req: SyncRequest, _view: View, form: Vec<(String, String)>) -> Response {
    let api = req.api();
    let response = match Ctx::load(&req, &api).await {
        Ok(ctx) => {
            let stands = Stands::read(&form);
            ctx.save(Submitted::read(form), stands).await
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
        let page = SyncPage::load(req, api, Nav::Tracking, t.nav_tracking).await?;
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

    fn view_url(&self, saved: bool) -> String {
        let mut url = format!("{BASE}?profil={}", self.page.profil);
        if saved {
            url.push_str("&gespeichert=1");
        }
        url
    }

    /// The stored value of `s` on `platform` (default when not stored).
    fn stored(&self, s: &ServiceSetting, platform: Platform) -> Option<Value> {
        stored_in(self.snapshot(platform), s, platform)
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
        in_form: &HashSet<&str>,
    ) -> GroupView {
        group_card(group, self.lang(), true, |item| {
            let mut view = self.row(item, shown);
            view.set_visibility(self.conditions(item, shown, in_form));
            view
        })
    }

    fn row(&self, item: &'static Item, shown: &Shown) -> FieldView {
        let (t, lang) = (self.t(), self.lang());
        let Item::Setting(s) = item else {
            unreachable!("services.json: the tracking section has no access keys")
        };
        let field = s.shown_field();
        let row = Row {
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
        };
        field_view(row, shown, t, lang)
    }

    async fn save(self, submitted: Submitted, stands: Stands) -> Response {
        let (t, lang) = (self.t(), self.lang());
        if submitted.action == "uebernehmen" {
            return self.reapply(submitted);
        }
        // The settings the user changed, with their new (shown) value.
        let mut wanted: Vec<(&'static ServiceSetting, Value)> = Vec::new();
        let mut errors = HashMap::new();
        for name in &submitted.fields {
            // Only this page's settings; anything else posted is ignored.
            let Some(s) = tracking_setting(name) else {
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
            match parsed {
                Ok(Some(value)) => wanted.push((s, value)),
                Ok(None) => {}
                Err(e) => {
                    errors.insert(name.clone(), message(t, lang, &e));
                }
            }
        }
        if !errors.is_empty() {
            let shown = Shown::Submitted(Box::new(submitted), errors);
            return self.render(
                StatusCode::UNPROCESSABLE_ENTITY,
                &shown,
                &stands,
                None,
                Some(t.settings_invalid),
            );
        }
        if wanted.is_empty() {
            return Redirect::to(&self.view_url(false)).into_response();
        }
        // A changed setting reaches at least one device with a snapshot
        // (written there or already held).
        let landed = DEVICES.into_iter().any(|platform| {
            let snapshot = self.snapshot(platform);
            wanted
                .iter()
                .any(|(s, value)| target(snapshot, platform, s, value).is_some())
        });
        if !landed {
            // Changed, but no device with a snapshot takes it (none has
            // one yet, or only the other knows the setting): nothing is
            // saved; the page shows which device has no snapshot.
            let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
            return self.render(
                StatusCode::UNPROCESSABLE_ENTITY,
                &shown,
                &stands,
                None,
                Some(t.services_nothing_saved),
            );
        }
        // Without the values the form showed, a setting an app changed
        // cannot be told from one the user changed: no save on a newer state.
        let resolvable = tells_changes(&submitted, |name| {
            tracking_setting(name).map(|s| s.shown_field())
        });
        let api = self.page.api;
        let profil = self.page.profil;
        let mut conflicts = Vec::new();
        // Devices whose setting changes are written.
        let mut written = Vec::new();
        // An app's changes made meanwhile were kept.
        let mut kept = false;
        for platform in DEVICES {
            let mut retry = ConflictRetry::default();
            // The state read again after a refused push.
            let mut fresh: Option<Snapshot> = None;
            if stands.get(platform) != self.snapshot(platform).stand {
                // The form was rendered from an older state: the user's
                // changes go onto the current one.
                retry.stale();
            }
            loop {
                let snapshot = fresh.as_ref().unwrap_or_else(|| self.snapshot(platform));
                let changes = device_changes(snapshot, platform, &wanted);
                if changes.is_empty() {
                    break;
                }
                if retry.merged() && !resolvable {
                    conflicts.push(platform);
                    break;
                }
                let error = match snapshot.write(api, profil, platform, &changes, &[]).await {
                    Ok(()) => {
                        written.push(platform);
                        kept |= retry.merged();
                        break;
                    }
                    Err(SyncError::Rejected(409)) if resolvable && retry.again() => {
                        match Snapshot::pull(api, platform, profil).await {
                            Ok(snapshot) => {
                                fresh = Some(snapshot);
                                continue;
                            }
                            Err(e) => e,
                        }
                    }
                    Err(SyncError::Rejected(409)) => {
                        conflicts.push(platform);
                        break;
                    }
                    Err(e) => e,
                };
                // After another device was written: say which one is
                // missing and which one is saved.
                let partial = written.first().map(|saved| (platform, *saved));
                return self.failed(submitted, &stands, error, partial);
            }
        }
        if !conflicts.is_empty() {
            let devices = match conflicts.as_slice() {
                [one] => device_name(t, *one),
                _ => t.services_devices_both,
            };
            let error = t.services_conflict.replace("{devices}", devices);
            let shown = Shown::Submitted(Box::new(submitted), HashMap::new());
            return self.render(StatusCode::CONFLICT, &shown, &stands, None, Some(&error));
        }
        let mut url = self.view_url(true);
        if kept {
            url.push_str(KEPT_QUERY);
        }
        Redirect::to(&url).into_response()
    }

    /// A write failed (not a conflict): the form again with the message.
    /// `partial` is (missing, saved) when another device was already
    /// written.
    fn failed(
        &self,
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
        self.render(status, &shown, stands, None, Some(&message))
    }

    /// After a conflict: the user's changes on the current states, for
    /// review; nothing is saved. The changed settings keep the values the
    /// old form showed (`o:`): one device may already hold the new value,
    /// the other still needs it.
    fn reapply(self, submitted: Submitted) -> Response {
        let mut fresh = reapplied(&submitted, |name| {
            tracking_setting(name).map(|s| s.shown_field())
        });
        for name in &fresh.fields {
            if let Some(originals) = submitted.originals.get(name) {
                fresh.originals.insert(name.clone(), originals.clone());
            }
        }
        let shown = Shown::Submitted(Box::new(fresh), HashMap::new());
        let stands = self.stands();
        self.render(
            StatusCode::OK,
            &shown,
            &stands,
            Some(self.t().settings_reapplied),
            None,
        )
    }

    fn render(
        &self,
        status: StatusCode,
        shown: &Shown,
        stands: &Stands,
        notice: Option<&str>,
        error: Option<&str>,
    ) -> Response {
        let t = self.t();
        let groups = groups();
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
            .map(|g| self.group_view(g, shown, &in_form))
            .collect();
        let split = column_split(&groups);
        let missing = DEVICES
            .iter()
            .filter(|p| !self.snapshot(**p).present)
            .map(|p| match p {
                Platform::Tv => t.services_no_snapshot_tv,
                Platform::Mobile => t.services_no_snapshot_mobile,
            })
            .collect();
        let reload = self.view_url(false);
        let body = layout::render(&TrackingTemplate {
            t,
            csrf: &self.page.account.csrf,
            title: self.page.title,
            subtitle: t
                .tracking_subtitle
                .replace("{name}", &self.page.profile().name),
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

/// The stored value of `s` in `snapshot` of `platform` (default when not
/// stored).
fn stored_in(snapshot: &Snapshot, s: &ServiceSetting, platform: Platform) -> Option<Value> {
    let field = s.field(platform)?;
    Some(schema::current(platform.schema(), field, &snapshot.blob))
}

/// Where the user's `value` of `s` goes on `platform`: the device's field,
/// the value translated for it and the stored one; `None` when the device
/// has no snapshot, does not know the setting or the value, or the field is
/// read-only.
fn target(
    snapshot: &Snapshot,
    platform: Platform,
    s: &ServiceSetting,
    value: &Value,
) -> Option<(&'static Field, Value, Value)> {
    if !snapshot.present {
        return None;
    }
    let field = s.field(platform)?;
    let new = services::to_platform(s, platform, value)?;
    let stored = stored_in(snapshot, s, platform)?;
    (!field.readonly).then_some((field, new, stored))
}

/// The writes of the user's `wanted` settings to `snapshot` of
/// `platform`: those it does not hold yet.
fn device_changes(
    snapshot: &Snapshot,
    platform: Platform,
    wanted: &[(&'static ServiceSetting, Value)],
) -> Vec<(&'static Field, Value)> {
    wanted
        .iter()
        .filter_map(|(s, value)| target(snapshot, platform, s, value))
        .filter(|(field, new, stored)| !schema::same(field, new, stored))
        .map(|(field, new, _)| (field, new))
        .collect()
}

/// The device's name in messages.
fn device_name(t: &'static Texts, platform: Platform) -> &'static str {
    match platform {
        Platform::Tv => t.services_device_tv,
        Platform::Mobile => t.services_device_mobile,
    }
}

#[derive(Template)]
#[template(path = "tracking.html")]
struct TrackingTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    title: &'a str,
    subtitle: String,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The page shows settings only: [`Ctx::row`] relies on it.
    #[test]
    fn tracking_section_has_no_keys() {
        let items: Vec<&Item> = groups().iter().flat_map(|g| g.items.iter()).collect();
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| matches!(i, Item::Setting(_))));
        // Every setting found by its form name is one of this page.
        for i in items {
            if let Item::Setting(s) = i {
                assert!(tracking_setting(s.id).is_some_and(|t| t.id == s.id));
            }
        }
        assert!(tracking_setting("tmdb_enabled").is_none());
    }
}
