//! Requests of movies and series to Radarr and Sonarr.

pub mod arr;
pub mod clips;
pub mod guard;
pub mod lang;
pub mod link;
pub mod radarr;
pub mod sonarr;
pub mod web;

/// Request state shared by all add-on requests.
#[derive(Default)]
pub struct Requests {
    pub guard: guard::Guard,
}
