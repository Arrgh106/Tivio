//! `/manage/addons?profil=N`: the add-ons of a profile (Nuvio dashboard
//! section "Addons"). See [`super::sync_list`].

use axum::Router;

use super::layout::Nav;
use super::sync_list::{self, ListKind, ListTexts};
use crate::AppState;
use crate::i18n::Texts;

pub(super) static ADDONS: ListKind = ListKind {
    table: "addons",
    base: "/manage/addons",
    id_prefix: "addon",
    nav: Nav::Addons,
    manifest: true,
    repo_type: false,
    uses_primary: |p| p.uses_primary_addons,
    texts,
};

fn texts(t: &'static Texts) -> ListTexts {
    ListTexts {
        title: t.addons_title,
        count_one: t.addons_count_one,
        count_many: t.addons_count_many,
        add: t.addons_add,
        add_first: t.addons_add_first,
        edit_heading: t.addons_edit_heading,
        name_hint: t.addons_name_hint,
        url_hint: t.addons_url_hint,
        empty: t.addons_empty,
        unnamed: t.addons_unnamed,
        primary_notice: t.addons_primary_notice,
        delete_heading: t.addons_delete_heading,
        delete_text: t.addons_delete_text,
        delete_all_heading: t.addons_delete_all_heading,
        delete_all_text: t.addons_delete_all_text,
    }
}

pub fn routes() -> Router<AppState> {
    sync_list::routes(&ADDONS)
}
