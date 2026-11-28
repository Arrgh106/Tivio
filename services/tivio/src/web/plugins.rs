//! `/manage/plugins?profil=N`: the plugins of a profile (Nuvio dashboard
//! section "Plugins"). See [`super::sync_list`].

use axum::Router;

use super::layout::Nav;
use super::sync_list::{self, ListKind, ListTexts};
use crate::AppState;
use crate::i18n::Texts;

pub(super) static PLUGINS: ListKind = ListKind {
    table: "plugins",
    base: "/manage/plugins",
    id_prefix: "plugin",
    nav: Nav::Plugins,
    manifest: false,
    repo_type: true,
    uses_primary: |p| p.uses_primary_plugins,
    texts,
};

fn texts(t: &'static Texts) -> ListTexts {
    ListTexts {
        title: t.plugins_title,
        count_one: t.plugins_count_one,
        count_many: t.plugins_count_many,
        add: t.plugins_add,
        add_first: t.plugins_add_first,
        edit_heading: t.plugins_edit_heading,
        name_hint: t.plugins_name_hint,
        url_hint: t.plugins_url_hint,
        empty: t.plugins_empty,
        unnamed: t.plugins_unnamed,
        primary_notice: t.plugins_primary_notice,
        delete_heading: t.plugins_delete_heading,
        delete_text: t.plugins_delete_text,
        delete_all_heading: t.plugins_delete_all_heading,
        delete_all_text: t.plugins_delete_all_text,
    }
}

pub fn routes() -> Router<AppState> {
    sync_list::routes(&PLUGINS)
}
