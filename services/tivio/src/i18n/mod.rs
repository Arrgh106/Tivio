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
    pub close: &'static str,
    pub info_sources: &'static str,
    pub info_pin: &'static str,
    pub pin_on: &'static str,
    pub pin_off: &'static str,
    pub error_profiles_full: &'static str,
    pub error_primary_delete: &'static str,
    pub error_profile_name: &'static str,
    pub error_avatar_color: &'static str,
    pub error_internal: &'static str,

    pub sources_title: &'static str,
    pub sources_subtitle: &'static str,
    pub sources_add: &'static str,
    pub sources_own: &'static str,
    pub sources_accepted: &'static str,
    pub sources_empty: &'static str,
    pub source_address: &'static str,
    pub source_profiles: &'static str,
    pub source_no_profiles: &'static str,
    pub source_owner: &'static str,
    pub source_edit: &'static str,
    pub source_delete: &'static str,
    pub source_delete_heading: &'static str,
    pub source_delete_text: &'static str,
    pub source_delete_confirm: &'static str,
    pub source_assign_profiles: &'static str,
    pub source_offer_hint: &'static str,
    pub source_assign: &'static str,
    pub source_unassign: &'static str,
    pub source_new_title: &'static str,
    pub source_new_subtitle: &'static str,
    pub field_kind: &'static str,
    pub kind_jellyfin_hint: &'static str,
    pub kind_plex_hint: &'static str,
    pub kind_xtream_hint: &'static str,
    pub kind_m3u_hint: &'static str,
    pub tag_soon: &'static str,
    pub field_public_url: &'static str,
    pub field_public_url_hint: &'static str,
    pub field_internal_url: &'static str,
    pub field_internal_url_hint: &'static str,
    pub field_admin_key: &'static str,
    pub field_admin_key_hint: &'static str,
    pub field_username: &'static str,
    pub field_password: &'static str,
    pub xtream_login_hint: &'static str,
    pub plex_new_hint: &'static str,
    pub secret_unchanged: &'static str,
    pub secret_unchanged_hint: &'static str,
    pub source_edit_subtitle: &'static str,
    pub back_to_sources: &'static str,
    pub section_settings: &'static str,
    pub source_delete_card: &'static str,
    pub test_connection: &'static str,
    pub test_connected: &'static str,
    pub test_unreachable: &'static str,
    pub test_auth_failed: &'static str,
    pub test_unexpected: &'static str,
    pub access_none: &'static str,
    pub access_own: &'static str,
    pub access_source_wide: &'static str,
    pub access_missing: &'static str,
    pub access_change: &'static str,
    pub access_heading: &'static str,
    pub field_jellyfin_user: &'static str,
    pub jellyfin_user_choose: &'static str,
    pub field_jellyfin_password: &'static str,
    pub jellyfin_password_hint: &'static str,
    pub jellyfin_users_failed: &'static str,
    pub field_plex_token: &'static str,
    pub plex_token_hint: &'static str,
    pub xtream_profile_hint: &'static str,
    pub plex_owner_title: &'static str,
    pub plex_owner_text: &'static str,
    pub plex_owner_ack: &'static str,
    pub plex_owner_save: &'static str,
    pub error_source_name: &'static str,
    pub error_source_url: &'static str,
    pub error_source_kind: &'static str,
    pub error_admin_key: &'static str,
    pub error_xtream_login: &'static str,
    pub error_plex_token: &'static str,
    pub error_jellyfin_user: &'static str,
    pub error_jellyfin_login: &'static str,
    pub test_blocked: &'static str,
    pub test_no_credential: &'static str,
    pub error_internal_url_admin: &'static str,
    pub plex_unknown_title: &'static str,
    pub plex_unknown_text: &'static str,

    pub offers_open_sr: &'static str,
    pub offers_title: &'static str,
    pub offers_subtitle: &'static str,
    pub offers_open: &'static str,
    pub offers_accepted: &'static str,
    pub offers_empty: &'static str,
    pub offers_open_empty: &'static str,
    pub offer_accept: &'static str,
    pub offer_decline: &'static str,
    pub offer_accept_heading: &'static str,
    pub offer_accept_text: &'static str,
    pub offer_decline_heading: &'static str,
    pub offer_decline_text: &'static str,
    pub offer_stop: &'static str,
    pub error_offer_profiles: &'static str,
    pub offers_section: &'static str,
    pub offers_section_hint: &'static str,
    pub offer_new: &'static str,
    pub offer_new_heading: &'static str,
    pub field_offer_account: &'static str,
    pub offer_account_choose: &'static str,
    pub offers_none_sent: &'static str,
    pub offers_no_targets: &'static str,
    pub offer_state_offered: &'static str,
    pub offer_state_accepted: &'static str,
    pub offer_state_declined: &'static str,
    pub offer_again: &'static str,
    pub offer_revoke: &'static str,
    pub offer_revoke_heading: &'static str,
    pub offer_revoke_text: &'static str,
    pub offer_revoke_confirm: &'static str,
    pub offer_jellyfin_hint: &'static str,
    pub offer_plex_hint: &'static str,
    pub offer_xtream_hint: &'static str,
    pub offer_plex_owner_text: &'static str,
    pub offer_plex_unknown_text: &'static str,
    pub offer_plex_owner_ack: &'static str,
    pub error_offer_account: &'static str,
    pub error_offer_accepted: &'static str,
    pub offer_no_profiles: &'static str,
    pub offer_no_profiles_link: &'static str,

    pub admin_accounts_subtitle: &'static str,
    pub admin_account_new: &'static str,
    pub admin_account_new_heading: &'static str,
    pub admin_account_new_hint: &'static str,
    pub field_email: &'static str,
    pub field_display_name: &'static str,
    pub admin_col_own_sources: &'static str,
    pub admin_col_created: &'static str,
    pub tag_admin: &'static str,
    pub tag_banned: &'static str,
    pub tag_you: &'static str,
    pub admin_manage_profiles: &'static str,
    pub admin_reset_link: &'static str,
    pub admin_ban: &'static str,
    pub admin_unban: &'static str,
    pub admin_ban_heading: &'static str,
    pub admin_ban_text: &'static str,
    pub admin_delete_heading: &'static str,
    pub admin_delete_text: &'static str,
    pub admin_grant: &'static str,
    pub admin_revoke: &'static str,
    pub error_account_email: &'static str,
    pub error_account_name: &'static str,
    pub error_account_exists: &'static str,
    pub error_self_delete: &'static str,
    pub error_self_ban: &'static str,
    pub error_last_admin: &'static str,
    pub error_accounts_unavailable: &'static str,
    pub error_link_failed: &'static str,
    pub admin_link_created_title: &'static str,
    pub admin_link_reset_title: &'static str,
    pub admin_link_for: &'static str,
    pub admin_link_text: &'static str,
    pub admin_link_label: &'static str,
    pub copy: &'static str,
    pub copied: &'static str,
    pub back_to_accounts: &'static str,
    pub admin_sources_subtitle: &'static str,
    pub admin_sources_empty: &'static str,
    pub admin_col_offers: &'static str,
    pub admin_audit_subtitle: &'static str,
    pub audit_col_time: &'static str,
    pub audit_col_actor: &'static str,
    pub audit_col_action: &'static str,
    pub audit_col_target: &'static str,
    pub audit_col_details: &'static str,
    pub audit_empty: &'static str,
    pub audit_actor_deleted: &'static str,
    pub page_newer: &'static str,
    pub page_older: &'static str,
    pub page_label: &'static str,
    pub invite_title: &'static str,
    pub invite_heading: &'static str,
    pub invite_subtitle: &'static str,
    pub field_new_password: &'static str,
    pub field_password_confirm: &'static str,
    pub invite_password_hint: &'static str,
    pub invite_submit: &'static str,
    pub invite_invalid: &'static str,
    pub invite_rejected: &'static str,
    pub error_password_length: &'static str,
    pub error_password_mismatch: &'static str,
    pub to_login: &'static str,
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
