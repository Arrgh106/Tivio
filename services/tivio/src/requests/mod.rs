//! Requests of movies and series to Radarr and Sonarr.

pub mod arr;
pub mod clips;
pub mod entries;
pub mod execute;
pub mod guard;
pub mod lang;
pub mod link;
pub mod live;
pub mod radarr;
pub mod sonarr;
pub mod status;
pub mod web;

/// Request state shared by all add-on requests.
#[derive(Default)]
pub struct Requests {
    pub guard: guard::Guard,
    /// Recent states of titles in Radarr/Sonarr.
    pub status: status::StatusCache,
    /// Requests of one title are carried out one at a time.
    pub titles: execute::TitleLocks,
    /// Live status connections and their pollers.
    pub live: live::Live,
}
