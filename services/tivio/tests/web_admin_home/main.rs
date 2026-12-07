//! Root's page "Startseite": the tabs "Reihen" ([`rows`]), "Sammlungen"
//! ([`collections`]) and "Ohne Freigabe" ([`ratings`]), and the old
//! addresses of the former pages "Kataloge" and "Sammlungen".
//!
//! The tables are global, so all tests of this binary run one at a time
//! ([`LOCK`]).

#[path = "../common/mod.rs"]
mod common;

mod collections;
mod preview;
mod ratings;
mod rows;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
