//! Geo restriction of a stream: where in the world it may be played.

/// Where an entry may be played from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeoScope {
    /// No restriction known.
    Unrestricted,
    /// Only from these countries or regions (`DE`, `AT`, `CH`, `EU`, ...).
    Only(Vec<String>),
}

impl GeoScope {
    /// Reads the film list's geo field: empty means unrestricted, otherwise
    /// the codes separated by `-` (`DE-AT-CH`). SRF leaves the field empty
    /// for everything but only serves Switzerland, so an empty field of the
    /// channel `SRF` means `CH`.
    pub fn parse(field: &str, channel: &str) -> GeoScope {
        let codes: Vec<String> = field
            .split('-')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect();
        if !codes.is_empty() {
            GeoScope::Only(codes)
        } else if channel.eq_ignore_ascii_case("SRF") {
            GeoScope::Only(vec!["CH".to_owned()])
        } else {
            GeoScope::Unrestricted
        }
    }
}
