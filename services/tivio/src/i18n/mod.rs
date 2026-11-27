//! UI texts. German is the default; English for the open-source audience.
//!
//! Every language is a [`Texts`] value, so all languages have the same keys
//! (the compiler checks it).

mod de;
mod en;

use std::convert::Infallible;

use axum::extract::FromRequestParts;
use axum::http::header;
use axum::http::request::Parts;

/// All UI strings of one language.
pub struct Texts {
    /// Value of `<html lang>`.
    pub html_lang: &'static str,
    pub skip_to_content: &'static str,
    pub nav_label: &'static str,
    pub nav_home: &'static str,
    pub nav_overview: &'static str,
    pub nav_profiles: &'static str,
    pub nav_sources: &'static str,
    pub nav_offers: &'static str,
    pub nav_account: &'static str,
    pub nav_sections: &'static str,
    pub group_general: &'static str,
    pub group_sources: &'static str,
    pub group_admin: &'static str,
    pub nav_admin_accounts: &'static str,
    pub nav_admin_sources: &'static str,
    pub nav_admin_audit: &'static str,
    pub nav_login: &'static str,
    pub nav_logout: &'static str,
    pub theme_toggle: &'static str,

    pub login_title: &'static str,
    pub login_heading: &'static str,
    pub login_subtitle: &'static str,
    pub login_email: &'static str,
    pub login_email_placeholder: &'static str,
    pub login_password: &'static str,
    pub login_submit: &'static str,
    pub login_failed: &'static str,
    pub login_rate_limited: &'static str,
    pub login_unavailable: &'static str,
    pub login_footnote: &'static str,
    pub request_rejected: &'static str,

    pub overview_title: &'static str,
    pub overview_subtitle: &'static str,
    pub overview_admin_label: &'static str,
    pub stat_account: &'static str,
    pub stat_profiles: &'static str,
    pub stat_profiles_of: &'static str,
    pub stat_open_offers: &'static str,
    pub open_offers_link: &'static str,
    pub section_profiles: &'static str,
    pub manage_link: &'static str,
    pub no_sources: &'static str,
    pub profile_fallback: &'static str,
    pub tag_primary: &'static str,
    pub tag_via_offer: &'static str,
    pub profiles_title: &'static str,
    pub profiles_count_of: &'static str,
    pub profiles_hint: &'static str,
    pub profiles_add: &'static str,
    pub profiles_max_reached: &'static str,
    pub profile_new_heading: &'static str,
    pub profile_edit: &'static str,
    pub profile_edit_heading: &'static str,
    pub profile_pin_reset: &'static str,
    pub profile_delete: &'static str,
    pub profile_delete_heading: &'static str,
    pub profile_delete_text: &'static str,
    pub profile_delete_confirm: &'static str,
    pub field_name: &'static str,
    pub field_avatar_color: &'static str,
    pub save: &'static str,
    pub create: &'static str,
    pub cancel: &'static str,
    pub info_sources: &'static str,
    pub info_pin: &'static str,
    pub pin_on: &'static str,
    pub pin_off: &'static str,
    pub error_profiles_full: &'static str,
    pub error_primary_delete: &'static str,
    pub error_profile_name: &'static str,
    pub error_avatar_color: &'static str,
    pub error_internal: &'static str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    De,
    En,
}

impl Lang {
    pub fn texts(self) -> &'static Texts {
        match self {
            Lang::De => &de::TEXTS,
            Lang::En => &en::TEXTS,
        }
    }

    /// The supported language the client prefers most (highest `q`, the
    /// earlier entry on ties); German when none is acceptable.
    pub fn from_accept_language(value: &str) -> Lang {
        let mut best: Option<(Lang, f32)> = None;
        for entry in value.split(',') {
            let mut parts = entry.split(';');
            let tag = parts.next().unwrap_or("").trim();
            let primary = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
            let lang = match primary.as_str() {
                "de" => Lang::De,
                "en" => Lang::En,
                _ => continue,
            };
            let q = parts
                .filter_map(|p| p.trim().strip_prefix("q="))
                .find_map(|q| q.trim().parse::<f32>().ok())
                .unwrap_or(1.0);
            if q > 0.0 && best.is_none_or(|(_, b)| q > b) {
                best = Some((lang, q));
            }
        }
        best.map_or(Lang::De, |(lang, _)| lang)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Lang {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Lang, Infallible> {
        Ok(parts
            .headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok())
            .map_or(Lang::De, Lang::from_accept_language))
    }
}
