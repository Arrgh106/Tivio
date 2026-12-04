//! Central integrations: Root sets standard values for the integrations
//! (settings of `services.json`, section "integrationen", and the access
//! keys of [`crate::settings_schema::services::keys`]); Tivio distributes
//! them to every profile that follows them and leaves own adjustments alone.
//!
//! [`decide`] holds the rules, without the database.

pub mod decide;
