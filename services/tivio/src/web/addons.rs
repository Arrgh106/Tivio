//! `/manage/addons`: the former add-ons page. Since part C Tivio no longer
//! shows or manages add-ons (the apps get Tivio's add-on, see
//! [`crate::addon_rows`] and migration 35); the old address and everything
//! below it (bookmarks, forms of an open old page) lead to the overview.

use axum::Router;
use axum::response::Redirect;
use axum::routing::any;

use crate::AppState;

const BASE: &str = "/manage/addons";

/// Where the old address leads.
const TARGET: &str = "/manage";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(BASE, any(gone))
        .route(&format!("{BASE}/{{*rest}}"), any(gone))
}

/// `303 See Other` to the overview, for every method (a `POST` of an old
/// form changes nothing).
async fn gone() -> Redirect {
    Redirect::to(TARGET)
}
