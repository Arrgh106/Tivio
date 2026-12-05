//! Central integrations: Root sets standard values for the integrations
//! (settings of `services.json`, section "integrationen", and the access
//! keys of [`crate::settings_schema::services::keys`]); Tivio delivers every
//! change Root saves to every profile once, afterwards what the app changes
//! stays until Root changes that value again ("wer zuletzt ändert, gewinnt").
//!
//! [`decide`] holds the rules, without the database; [`store`] keeps Root's
//! standards; [`reconcile`] delivers them.

pub mod decide;
pub mod reconcile;
pub mod store;
