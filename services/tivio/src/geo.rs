//! Geo restriction of a stream: where in the world it may be played, and
//! which country a device is in.
//!
//! The device country comes from an offline database (DB-IP Lite Country,
//! `TIVIO_GEO_DB`); Tivio never asks an online geo service.

use std::net::IpAddr;
use std::path::Path;

use crate::AppState;
use crate::home::HomeNet;

/// The 27 member states `EU` stands for.
const EU_MEMBERS: [&str; 27] = [
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU", "IE", "IT", "LV",
    "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE",
];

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

    /// Whether the entry may be played from `country` (two letters, any
    /// case). `EU` in the scope stands for every EU member state.
    pub fn allows(&self, country: &str) -> bool {
        match self {
            GeoScope::Unrestricted => true,
            GeoScope::Only(codes) => codes.iter().any(|code| {
                code.eq_ignore_ascii_case(country)
                    || (code.eq_ignore_ascii_case("EU")
                        && EU_MEMBERS.iter().any(|m| m.eq_ignore_ascii_case(country)))
            }),
        }
    }

    /// The short note for the stream label (`nur DE`, `nur DACH`,
    /// `nur DE/AT/CH/EU`); none when unrestricted.
    pub fn hint(&self) -> Option<String> {
        let GeoScope::Only(codes) = self else {
            return None;
        };
        if codes.len() == 3
            && ["DE", "AT", "CH"]
                .iter()
                .zip(codes)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            return Some("nur DACH".to_owned());
        }
        Some(format!("nur {}", codes.join("/")))
    }
}

/// Where an address is in the world.
pub trait CountryDb: Send + Sync {
    /// The upper-case ISO country code, if known.
    fn country(&self, ip: IpAddr) -> Option<String>;
}

/// The mmdb file (DB-IP Lite Country) behind [`CountryLookup`].
struct Mmdb(maxminddb::Reader<Vec<u8>>);

impl CountryDb for Mmdb {
    fn country(&self, ip: IpAddr) -> Option<String> {
        let found = self.0.lookup(ip).ok()?;
        let code: Option<&str> = found
            .decode_path(&maxminddb::path!["country", "iso_code"])
            .ok()?;
        code.map(str::to_ascii_uppercase)
    }
}

/// Country lookup by address; without a database it knows nothing.
#[derive(Default)]
pub struct CountryLookup {
    db: Option<Box<dyn CountryDb>>,
}

impl CountryLookup {
    /// Opens the mmdb file. A missing or unreadable file is logged once and
    /// leaves a lookup that always answers `None`.
    pub fn open(path: &Path) -> CountryLookup {
        match maxminddb::Reader::open_readfile(path) {
            Ok(reader) => CountryLookup::with_db(Box::new(Mmdb(reader))),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Länderdatenbank nicht lesbar, Geosperren können nicht geprüft werden"
                );
                CountryLookup::default()
            }
        }
    }

    /// A lookup on any database (tests).
    pub fn with_db(db: Box<dyn CountryDb>) -> CountryLookup {
        CountryLookup { db: Some(db) }
    }
}

impl CountryDb for CountryLookup {
    /// An IPv4 address mapped into IPv6 (`::ffff:a.b.c.d`) is looked up as
    /// the IPv4 address.
    fn country(&self, ip: IpAddr) -> Option<String> {
        self.db.as_ref()?.country(ip.to_canonical())
    }
}

/// What [`resolve_device`] decides.
#[derive(Debug, PartialEq, Eq)]
enum DeviceCountry {
    /// At home or local: the server's country.
    Server,
    Found(String),
    Unknown,
}

fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

fn resolve_device(ip: Option<IpAddr>, home: &HomeNet, geo: &CountryLookup) -> DeviceCountry {
    let Some(ip) = ip.map(|ip| ip.to_canonical()) else {
        return DeviceCountry::Unknown;
    };
    if home.is_home(Some(ip)) || is_local(ip) {
        return DeviceCountry::Server;
    }
    geo.country(ip)
        .map_or(DeviceCountry::Unknown, DeviceCountry::Found)
}

/// The country the device is in: the server's country for the home network
/// and local addresses, otherwise from the database; `None` when it cannot
/// be told (no address, not in the database).
pub async fn device_country(state: &AppState, ip: Option<IpAddr>) -> Option<String> {
    match resolve_device(ip, &state.home, &state.geo) {
        DeviceCountry::Server => Some(crate::locale::country(state).await),
        DeviceCountry::Found(country) => Some(country),
        DeviceCountry::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::net::IpAddr;
    use std::sync::Mutex;

    use super::*;
    use crate::home::HomeNet;

    fn only(codes: &str) -> GeoScope {
        GeoScope::parse(codes, "ARD")
    }

    #[test]
    fn scope_country_matrix() {
        let dach = only("DE-AT-CH");
        assert!(dach.allows("AT") && dach.allows("de"));
        assert!(!dach.allows("FR"));
        let eu = only("DE-AT-CH-EU");
        assert!(eu.allows("FR") && eu.allows("fr") && eu.allows("DE"));
        assert!(!eu.allows("US") && !eu.allows("GB"));
        let ch = GeoScope::parse("", "SRF");
        assert!(ch.allows("CH") && !ch.allows("DE"));
        assert!(GeoScope::Unrestricted.allows("US"));
    }

    #[test]
    fn eu_means_all_27_members() {
        let eu = only("EU");
        for c in "AT BE BG HR CY CZ DK EE FI FR DE GR HU IE IT LV LT LU MT NL PL PT RO SK SI ES SE"
            .split(' ')
        {
            assert!(eu.allows(c), "{c}");
        }
        for c in ["GB", "CH", "NO", "US", "EU"] {
            assert!(!eu.allows(c) || c == "EU", "{c}");
        }
    }

    #[test]
    fn hint_texts() {
        assert_eq!(GeoScope::Unrestricted.hint(), None);
        assert_eq!(only("DE").hint().as_deref(), Some("nur DE"));
        assert_eq!(only("DE-AT-CH").hint().as_deref(), Some("nur DACH"));
        assert_eq!(
            only("DE-AT-CH-EU").hint().as_deref(),
            Some("nur DE/AT/CH/EU")
        );
        assert_eq!(GeoScope::parse("", "SRF").hint().as_deref(), Some("nur CH"));
    }

    /// Records every address it is asked about.
    #[derive(Default)]
    struct Fake {
        known: HashMap<IpAddr, &'static str>,
        asked: Mutex<Vec<IpAddr>>,
    }

    impl CountryDb for Fake {
        fn country(&self, ip: IpAddr) -> Option<String> {
            self.asked.lock().unwrap().push(ip);
            self.known.get(&ip).map(|c| (*c).to_owned())
        }
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn lookup() -> CountryLookup {
        let mut fake = Fake::default();
        fake.known.insert(ip("203.0.113.7"), "AU");
        fake.known.insert(ip("2001:db8::1"), "NZ");
        CountryLookup::with_db(Box::new(fake))
    }

    #[test]
    fn lookup_v4_v6_and_mapped() {
        let l = lookup();
        assert_eq!(l.country(ip("203.0.113.7")).as_deref(), Some("AU"));
        assert_eq!(l.country(ip("2001:db8::1")).as_deref(), Some("NZ"));
        // `::ffff:a.b.c.d` is looked up as `a.b.c.d`.
        assert_eq!(l.country(ip("::ffff:203.0.113.7")).as_deref(), Some("AU"));
        assert_eq!(l.country(ip("198.51.100.1")), None);
    }

    #[test]
    fn mapped_address_reaches_the_db_unmapped() {
        let fake = std::sync::Arc::new(Fake::default());
        struct Shared(std::sync::Arc<Fake>);
        impl CountryDb for Shared {
            fn country(&self, ip: IpAddr) -> Option<String> {
                self.0.country(ip)
            }
        }
        let l = CountryLookup::with_db(Box::new(Shared(fake.clone())));
        l.country(ip("::ffff:203.0.113.7"));
        assert_eq!(*fake.asked.lock().unwrap(), vec![ip("203.0.113.7")]);
    }

    #[test]
    fn missing_file_always_none() {
        let l = CountryLookup::open(std::path::Path::new("/nonexistent/none.mmdb"));
        assert_eq!(l.country(ip("8.8.8.8")), None);
        assert_eq!(l.country(ip("2001:4860:4860::8888")), None);
    }

    fn resolve(addr: Option<&str>) -> DeviceCountry {
        let home = HomeNet::new(vec!["198.18.0.0/15".parse().unwrap()]);
        resolve_device(addr.map(ip), &home, &lookup())
    }

    #[test]
    fn device_country_decision() {
        use DeviceCountry::*;
        assert_eq!(resolve(None), Unknown);
        assert_eq!(resolve(Some("192.168.1.5")), Server);
        assert_eq!(resolve(Some("198.18.0.9")), Server); // extra home network
        assert_eq!(resolve(Some("127.0.0.1")), Server);
        assert_eq!(resolve(Some("::1")), Server);
        assert_eq!(resolve(Some("169.254.1.1")), Server);
        assert_eq!(resolve(Some("fe80::1")), Server);
        assert_eq!(resolve(Some("fd00::1")), Server);
        assert_eq!(resolve(Some("::ffff:10.0.0.1")), Server);
        assert_eq!(resolve(Some("203.0.113.7")), Found("AU".into()));
        assert_eq!(resolve(Some("::ffff:203.0.113.7")), Found("AU".into()));
        assert_eq!(resolve(Some("198.51.100.1")), Unknown);
    }

    /// Needs the real DB-IP Lite file: `TIVIO_GEO_DB=... cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn real_database_resolves_public_addresses() {
        let Ok(path) = std::env::var("TIVIO_GEO_DB") else {
            eprintln!("übersprungen: TIVIO_GEO_DB ist nicht gesetzt");
            return;
        };
        let l = CountryLookup::open(std::path::Path::new(&path));
        assert!(l.country(ip("8.8.8.8")).is_some());
        assert!(l.country(ip("2001:4860:4860::8888")).is_some());
        assert!(l.country(ip("::ffff:8.8.8.8")).is_some());
    }
}
