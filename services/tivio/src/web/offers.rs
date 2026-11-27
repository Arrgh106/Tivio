//! Offers between accounts (spec 7.2, "Variante a").
//!
//! Owner side, on the edit page of an own source: offer it to another account
//! with one restricted access for all of that account's profiles, change that
//! access, withdraw the offer. Recipient side, `/manage/angebote`: accept for
//! chosen profiles or decline.
//!
//! The recipient only ever sees the source's name and type and the owner's
//! display name, never addresses or credentials. Ids that do not belong to
//! the signed-in account are `404` without data. Every change writes its
//! audit entry (without secrets) in the same transaction; accepting assigns
//! the chosen profiles and syncs their add-on rows in that transaction too.

use std::collections::{BTreeSet, HashMap};

use askama::Template;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use serde_json::json;

use super::profiles::{kind_label, not_found};
use super::sources::{
    EditView, SourceId, audit_target, chips, edit_page, edit_path, internal, jellyfin_login,
    own_source, owner_check, see_other, stored_secret, valid_secret,
};
use super::{Account, layout};
use crate::AppState;
use crate::db::{
    self, AccessCredential, Actor, OfferState, ProfileRef, Source, SourceSecret, SourceType, UserId,
};
use crate::i18n::{Lang, Texts};
use crate::providers::plex;

const OFFERS_PATH: &str = "/manage/angebote";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(OFFERS_PATH, get(list))
        .route("/manage/angebote/{id}/annehmen", post(accept))
        .route("/manage/angebote/{id}/ablehnen", post(decline))
        .route("/manage/quellen/{id}/anbieten", post(offer))
        .route(
            "/manage/quellen/{id}/angebote/{to_user}/zugang",
            post(change_access),
        )
        .route(
            "/manage/quellen/{id}/angebote/{to_user}/zurueckziehen",
            post(revoke),
        )
}

/// The `{to_user}` of an offer route; `404` unless it is a UUID.
pub struct ToUser(UserId);

impl<S: Send + Sync> FromRequestParts<S> for ToUser {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Response> {
        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| not_found())?;
        params
            .get("to_user")
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .map(ToUser)
            .ok_or_else(not_found)
    }
}

// ---------------------------------------------------------------------------
// Owner side (part of the source edit page)
// ---------------------------------------------------------------------------

/// A sent offer as the owner's edit page lists it.
pub struct SentRow {
    pub(super) to_user: UserId,
    pub(super) name: String,
    pub(super) state: &'static str,
    /// `offered`, `accepted` or `declined` (for styling and the actions).
    pub(super) state_value: &'static str,
}

pub struct Target {
    pub(super) id: UserId,
    pub(super) name: String,
}

/// Plex owner token (or one that could not be checked) of an offer that
/// waits for the acknowledgement.
pub struct OfferConfirm {
    pub(super) to_user: UserId,
    /// Also the recipient's name once the page is rendered.
    pub(super) name: String,
    pub(super) unknown: bool,
    /// The offer exists: the form changes its access instead of offering.
    pub(super) update: bool,
}

/// Everything the edit page shows about the source's offers.
pub struct OwnerOffers {
    pub(super) sent: Vec<SentRow>,
    /// Accounts that can still get an offer (none pending or accepted).
    pub(super) targets: Vec<Target>,
    pub(super) confirm: Option<OfferConfirm>,
}

fn state_texts(t: &'static Texts, state: OfferState) -> (&'static str, &'static str) {
    match state {
        OfferState::Offered => (t.offer_state_offered, "offered"),
        OfferState::Accepted => (t.offer_state_accepted, "accepted"),
        OfferState::Declined => (t.offer_state_declined, "declined"),
    }
}

/// The offer data of an own source's edit page.
pub(super) async fn owner_offers(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
    confirm: Option<OfferConfirm>,
) -> Result<OwnerOffers, db::Error> {
    let sent = db::sent_offers(&state.db, actor, source.id).await?;
    let accounts = db::offer_targets(&state.db, actor).await?;
    let targets = accounts
        .iter()
        .filter(|a| {
            !sent
                .iter()
                .any(|s| s.to_user_id == a.user_id && s.state != OfferState::Declined)
        })
        .map(|a| Target {
            id: a.user_id,
            name: a.name.clone(),
        })
        .collect();
    let confirm = confirm.map(|c| OfferConfirm {
        name: accounts
            .iter()
            .find(|a| a.user_id == c.to_user)
            .map(|a| a.name.clone())
            .unwrap_or_default(),
        ..c
    });
    Ok(OwnerOffers {
        sent: sent
            .into_iter()
            .map(|s| {
                let (label, value) = state_texts(t, s.state);
                SentRow {
                    to_user: s.to_user_id,
                    name: s.name,
                    state: label,
                    state_value: value,
                }
            })
            .collect(),
        targets,
        confirm,
    })
}

/// The offer form: recipient and the access for it. Passwords are only used
/// for the Jellyfin login and never stored or shown.
#[derive(Deserialize, Default)]
pub struct OfferForm {
    #[serde(default)]
    to_user: String,
    #[serde(default)]
    jellyfin_user: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    owner_ack: String,
    #[serde(default)]
    xtream_username: String,
    #[serde(default)]
    xtream_password: String,
}

enum Problem {
    Invalid(&'static str),
    /// Plex owner token (`false`) or unchecked token (`true`) without
    /// acknowledgement.
    ConfirmOwner(bool),
}

/// The access an offer gets; never empty (R34: an Xtream offer without own
/// login gets a copy of the source's login).
async fn offer_access(
    state: &AppState,
    t: &'static Texts,
    actor: &Actor,
    source: &Source,
    form: &OfferForm,
) -> Result<AccessCredential, Problem> {
    match source.kind {
        SourceType::Jellyfin => {
            jellyfin_login(state, t, actor, source, &form.jellyfin_user, &form.password)
                .await
                .map_err(Problem::Invalid)
        }
        SourceType::Plex => {
            let token = form.token.trim();
            if token.is_empty() || !valid_secret(token) {
                return Err(Problem::Invalid(t.error_plex_token));
            }
            if form.owner_ack.is_empty() {
                match owner_check(state, actor, source, token).await {
                    plex::OwnerCheck::NotOwner => {}
                    plex::OwnerCheck::Owner => return Err(Problem::ConfirmOwner(false)),
                    plex::OwnerCheck::Unknown => return Err(Problem::ConfirmOwner(true)),
                }
            }
            Ok(AccessCredential::Plex {
                token: token.to_owned(),
            })
        }
        SourceType::Xtream => {
            let username = form.xtream_username.trim();
            let password = form.xtream_password.as_str();
            if !valid_secret(username) || !valid_secret(password) {
                return Err(Problem::Invalid(t.error_xtream_login));
            }
            match (username.is_empty(), password.is_empty()) {
                (false, false) => Ok(AccessCredential::Xtream {
                    username: username.to_owned(),
                    password: password.to_owned(),
                }),
                (true, true) => match stored_secret(state, actor, source).await {
                    Some(SourceSecret::Xtream { username, password }) => {
                        Ok(AccessCredential::Xtream { username, password })
                    }
                    _ => Err(Problem::Invalid(t.error_xtream_login)),
                },
                _ => Err(Problem::Invalid(t.error_xtream_login)),
            }
        }
        SourceType::M3u => Err(Problem::Invalid(t.error_source_kind)),
    }
}

/// The edit page again, `422`, with an error or the Plex acknowledgement.
async fn problem_page(
    state: &AppState,
    lang: Lang,
    account: &Account,
    source: &Source,
    problem: Problem,
    to_user: UserId,
    update: bool,
) -> Response {
    let mut view = EditView::of(source);
    view.status = StatusCode::UNPROCESSABLE_ENTITY;
    match problem {
        Problem::Invalid(message) => view.error = Some(message),
        Problem::ConfirmOwner(unknown) => {
            view.offer_confirm = Some(OfferConfirm {
                to_user,
                name: String::new(),
                unknown,
                update,
            });
        }
    }
    edit_page(state, lang, account, source, view).await
}

/// What a write inside the offer transaction found.
enum Outcome {
    Done,
    /// The offer is in a state that does not allow this action.
    WrongState,
}

/// `POST /manage/quellen/{id}/anbieten`: a new offer, or a declined one made
/// again with a new access. An accepted offer changes its access separately.
pub async fn offer(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    Form(form): Form<OfferForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let source = match own_source(&state, actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let to_user = uuid::Uuid::parse_str(form.to_user.trim()).ok();
    let targets = match db::offer_targets(&state.db, actor).await {
        Ok(targets) => targets,
        Err(e) => return internal(lang, e),
    };
    let Some(to_user) = to_user.filter(|u| targets.iter().any(|a| a.user_id == *u)) else {
        let problem = Problem::Invalid(t.error_offer_account);
        return problem_page(
            &state,
            lang,
            &account,
            &source,
            problem,
            actor.user_id,
            false,
        )
        .await;
    };
    // Cheap check before any login against the media server; repeated
    // under the row lock below.
    match db::sent_offers(&state.db, actor, id).await {
        Ok(sent)
            if sent
                .iter()
                .any(|s| s.to_user_id == to_user && s.state == OfferState::Accepted) =>
        {
            let problem = Problem::Invalid(t.error_offer_accepted);
            return problem_page(&state, lang, &account, &source, problem, to_user, false).await;
        }
        Ok(_) => {}
        Err(e) => return internal(lang, e),
    }
    let access = match offer_access(&state, t, actor, &source, &form).await {
        Ok(access) => access,
        Err(problem) => {
            return problem_page(&state, lang, &account, &source, problem, to_user, false).await;
        }
    };
    let plain = access.to_json();
    let saved = async {
        let mut tx = state.db.begin().await?;
        let before = db::offer_state_in(&mut tx, actor, id, to_user).await?;
        if before == Some(OfferState::Accepted) {
            return Ok(Outcome::WrongState);
        }
        db::offer_source_in(
            &mut tx,
            &state.config.secret_key,
            actor,
            id,
            to_user,
            &plain,
        )
        .await?;
        db::audit(
            &mut *tx,
            actor,
            "offer.create",
            &audit_target(id),
            json!({ "to": to_user, "again": before.is_some() }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(Outcome::Done)
    }
    .await;
    match saved {
        Ok(Outcome::Done) => see_other(&edit_path(id)),
        Ok(Outcome::WrongState) => {
            let problem = Problem::Invalid(t.error_offer_accepted);
            problem_page(&state, lang, &account, &source, problem, to_user, false).await
        }
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// `POST /manage/quellen/{id}/angebote/{to_user}/zugang`: a new access for a
/// pending or accepted offer; its state stays (the recipient's profiles use
/// the new access at once).
pub async fn change_access(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    ToUser(to_user): ToUser,
    Form(form): Form<OfferForm>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let source = match own_source(&state, actor, id).await {
        Ok(Some(source)) => source,
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    };
    let changeable =
        |s: Option<OfferState>| matches!(s, Some(OfferState::Offered | OfferState::Accepted));
    match db::sent_offers(&state.db, actor, id).await {
        Ok(sent)
            if changeable(
                sent.iter()
                    .find(|s| s.to_user_id == to_user)
                    .map(|s| s.state),
            ) => {}
        Ok(_) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let access = match offer_access(&state, t, actor, &source, &form).await {
        Ok(access) => access,
        Err(problem) => {
            return problem_page(&state, lang, &account, &source, problem, to_user, true).await;
        }
    };
    let plain = access.to_json();
    let saved = async {
        let mut tx = state.db.begin().await?;
        let before = db::offer_state_in(&mut tx, actor, id, to_user).await?;
        if !changeable(before) {
            return Ok(Outcome::WrongState);
        }
        let affected = db::offer_source_in(
            &mut tx,
            &state.config.secret_key,
            actor,
            id,
            to_user,
            &plain,
        )
        .await?;
        db::audit(
            &mut *tx,
            actor,
            "offer.access",
            &audit_target(id),
            json!({ "to": to_user, "profiles": affected.len() }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(Outcome::Done)
    }
    .await;
    match saved {
        Ok(Outcome::Done) => see_other(&edit_path(id)),
        Ok(Outcome::WrongState) | Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// `POST /manage/quellen/{id}/angebote/{to_user}/zurueckziehen`: deletes the
/// offer; the source leaves all of the recipient's profiles at once.
pub async fn revoke(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    ToUser(to_user): ToUser,
) -> Response {
    let actor = &account.actor;
    match own_source(&state, actor, id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(e) => return internal(lang, e),
    }
    let revoked = async {
        let mut tx = state.db.begin().await?;
        let affected =
            db::revoke_offer_in(&mut tx, &state.config.public_url, actor, id, to_user).await?;
        db::audit(
            &mut *tx,
            actor,
            "offer.revoke",
            &audit_target(id),
            json!({ "to": to_user, "profiles": affected.len() }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(())
    }
    .await;
    match revoked {
        Ok(()) => see_other(&edit_path(id)),
        Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

// ---------------------------------------------------------------------------
// Recipient side
// ---------------------------------------------------------------------------

struct ProfileOption {
    index: i16,
    name: String,
    initial: String,
    color: String,
}

struct OfferCard {
    id: uuid::Uuid,
    name: String,
    kind: &'static str,
    owner: String,
    /// Names of the profiles that use it (accepted offers).
    profiles: String,
}

#[derive(Template)]
#[template(path = "offers.html")]
struct OffersTemplate<'a> {
    t: &'static Texts,
    csrf: &'a str,
    open: Vec<OfferCard>,
    accepted: Vec<OfferCard>,
    profiles: Vec<ProfileOption>,
    /// Why accepting failed, with the offer's name.
    error: Option<String>,
}

async fn offers_page(
    state: &AppState,
    lang: Lang,
    account: &Account,
    status: StatusCode,
    error: Option<(uuid::Uuid, &str)>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let me = actor.user_id;
    let loaded = async {
        Ok::<_, db::Error>((
            db::received_offers(&state.db, actor, me).await?,
            db::list_profiles(&state.db, actor, me).await?,
            db::profile_source_names(&state.db, actor, me).await?,
        ))
    }
    .await;
    let (offers, profiles, assigned) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => return internal(lang, e),
    };
    let profiles: Vec<ProfileOption> = chips(t, profiles)
        .into_iter()
        .map(|p| ProfileOption {
            index: p.index,
            name: p.name,
            initial: p.initial,
            color: p.color,
        })
        .collect();
    let (mut open, mut accepted) = (Vec::new(), Vec::new());
    for offer in offers {
        let names: Vec<&str> = profiles
            .iter()
            .filter(|p| {
                assigned
                    .iter()
                    .any(|a| a.source_id == offer.id && a.profile_index == p.index)
            })
            .map(|p| p.name.as_str())
            .collect();
        let card = OfferCard {
            id: offer.id,
            name: offer.name,
            kind: kind_label(offer.kind),
            owner: offer.owner_name,
            profiles: if names.is_empty() {
                t.source_no_profiles.to_owned()
            } else {
                names.join(", ")
            },
        };
        match offer.state {
            OfferState::Accepted => accepted.push(card),
            _ => open.push(card),
        }
    }
    let error =
        error.map(
            |(id, message)| match open.iter().chain(&accepted).find(|o| o.id == id) {
                Some(offer) => format!("{} · {message}", offer.name),
                None => message.to_owned(),
            },
        );
    let body = layout::render(&OffersTemplate {
        t,
        csrf: &account.csrf,
        open,
        accepted,
        profiles,
        error,
    });
    (
        status,
        layout::page(
            lang,
            t.offers_title,
            Some(account.viewer(layout::Nav::Offers)),
            body,
        ),
    )
        .into_response()
}

/// `GET /manage/angebote`: open and accepted offers to the account.
pub async fn list(State(state): State<AppState>, lang: Lang, account: Account) -> Response {
    offers_page(&state, lang, &account, StatusCode::OK, None).await
}

/// `POST /manage/angebote/{id}/annehmen` with one `profile` field per chosen
/// profile: accepts a pending offer and assigns the source to those profiles.
pub async fn accept(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let t = lang.texts();
    let actor = &account.actor;
    let me = actor.user_id;
    let mut chosen = BTreeSet::new();
    for (name, value) in &fields {
        if name == "profile" {
            match value.parse::<i16>() {
                Ok(index) => chosen.insert(index),
                Err(_) => return not_found(),
            };
        }
    }
    let profiles = match db::list_profiles(&state.db, actor, me).await {
        Ok(profiles) => profiles,
        Err(e) => return internal(lang, e),
    };
    if chosen
        .iter()
        .any(|i| !profiles.iter().any(|p| p.profile_index == *i))
    {
        return not_found();
    }
    let instance = db::Instance {
        key: &state.config.secret_key,
        public_url: &state.config.public_url,
    };
    let saved = async {
        let mut tx = state.db.begin().await?;
        if db::offer_state_in(&mut tx, actor, id, me).await? != Some(OfferState::Offered) {
            return Ok(Outcome::WrongState);
        }
        if chosen.is_empty() {
            // Checked here so that an offer that is not open stays a 404.
            return Ok(Outcome::Done);
        }
        db::decide_offer_in(&mut tx, &state.config.public_url, actor, id, me, true).await?;
        for &index in &chosen {
            let target = ProfileRef {
                user_id: me,
                profile_index: index,
            };
            db::assign_in(&mut tx, instance, actor, id, target, None, 0).await?;
        }
        let audit_profiles: Vec<String> = chosen
            .iter()
            .map(|&i| db::profile_audit_target(me, i))
            .collect();
        db::audit(
            &mut *tx,
            actor,
            "offer.accept",
            &audit_target(id),
            json!({ "profiles": audit_profiles }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(Outcome::Done)
    }
    .await;
    match saved {
        Ok(Outcome::Done) if chosen.is_empty() => {
            let error = Some((id, t.error_offer_profiles));
            offers_page(
                &state,
                lang,
                &account,
                StatusCode::UNPROCESSABLE_ENTITY,
                error,
            )
            .await
        }
        Ok(Outcome::Done) => see_other(OFFERS_PATH),
        Ok(Outcome::WrongState) | Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

/// `POST /manage/angebote/{id}/ablehnen`: declines a pending offer or stops
/// using an accepted one; the source leaves all of the account's profiles.
pub async fn decline(
    State(state): State<AppState>,
    lang: Lang,
    account: Account,
    SourceId(id): SourceId,
) -> Response {
    let actor = &account.actor;
    let me = actor.user_id;
    let saved = async {
        let mut tx = state.db.begin().await?;
        match db::offer_state_in(&mut tx, actor, id, me).await? {
            Some(OfferState::Offered | OfferState::Accepted) => {}
            _ => return Ok(Outcome::WrongState),
        }
        let affected =
            db::decide_offer_in(&mut tx, &state.config.public_url, actor, id, me, false).await?;
        db::audit(
            &mut *tx,
            actor,
            "offer.decline",
            &audit_target(id),
            json!({ "profiles": affected.len() }),
        )
        .await?;
        tx.commit().await?;
        Ok::<_, db::Error>(Outcome::Done)
    }
    .await;
    match saved {
        Ok(Outcome::Done) => see_other(OFFERS_PATH),
        Ok(Outcome::WrongState) | Err(db::Error::NotFound | db::Error::Forbidden) => not_found(),
        Err(e) => internal(lang, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> OfferCard {
        OfferCard {
            id: uuid::Uuid::nil(),
            name: "Plex Familie".to_owned(),
            kind: "Plex",
            owner: "Familie N.".to_owned(),
            profiles: String::new(),
        }
    }

    fn render(profiles: Vec<ProfileOption>) -> String {
        layout::render(&OffersTemplate {
            t: Lang::De.texts(),
            csrf: "tok",
            open: vec![card()],
            accepted: Vec::new(),
            profiles,
            error: None,
        })
    }

    #[test]
    fn accept_dialog_without_profiles_links_to_profiles() {
        let html = render(Vec::new());
        assert!(html.contains("Lege zuerst ein Profil an."), "{html}");
        assert!(html.contains(r#"href="/manage/profile""#), "{html}");
        assert!(!html.contains(r#"name="profile""#), "{html}");
        assert!(
            !html.contains(r#"type="submit" class="btn-primary""#),
            "{html}"
        );

        let html = render(vec![ProfileOption {
            index: 1,
            name: "Thomas".to_owned(),
            initial: "T".to_owned(),
            color: "#E53935".to_owned(),
        }]);
        assert!(!html.contains("Lege zuerst ein Profil an."), "{html}");
        assert!(html.contains(r#"name="profile" value="1""#), "{html}");
    }
}
