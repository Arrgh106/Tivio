//! Configuration from environment variables.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, anyhow, bail};

pub const DEFAULT_LISTEN: &str = "0.0.0.0:8080";
/// Caddy is the one reverse proxy in front of the service by default.
const DEFAULT_PROXY_HOPS: u8 = 1;
/// Where `/terms` leads without `TIVIO_TERMS_URL`: the template on the
/// documentation site.
pub const DEFAULT_TERMS_URL: &str = "https://arrgh106.github.io/Tivio/de/terms/";
/// Where `/privacy` leads without `TIVIO_PRIVACY_URL`.
pub const DEFAULT_PRIVACY_URL: &str = "https://arrgh106.github.io/Tivio/de/privacy/";
/// Where the country database (DB-IP Lite Country) lies in the image.
pub const DEFAULT_GEO_DB: &str = "/usr/share/tivio/dbip-country-lite.mmdb";

pub struct Config {
    pub database_url: String,
    pub jwt_secret: String,
    /// GoTrue base URL without trailing slash, e.g. `http://auth:9999`.
    pub gotrue_url: String,
    pub anon_key: String,
    pub service_role_key: String,
    /// API gateway base URL without trailing slash (`GATEWAY_URL`): the Supabase
    /// interfaces (PostgREST, edge functions) the Nuvio sync data is read and
    /// written through, with the signed-in user's access token.
    pub gateway_url: String,
    /// AES-256-GCM key for stored credentials and the session cookie.
    pub secret_key: [u8; 32],
    pub public_url: String,
    pub tmdb_api_key: Option<String>,
    /// Where the setup code is written while no Root exists
    /// (`TIVIO_SETUP_CODE_FILE`, mode 0600, removed once Root exists); unset:
    /// the code is only logged. See [`crate::session::root`].
    pub setup_code_file: Option<PathBuf>,
    pub listen: SocketAddr,
    /// Number of reverse proxies in front of the service, Caddy included
    /// (TIVIO_PROXY_HOPS); decides which `X-Forwarded-For` entry is the client.
    pub proxy_hops: u8,
    /// DANGEROUS, for tests and local development only
    /// (`TIVIO_ALLOW_PRIVATE_SOURCES=true`): sources of every account may
    /// reach private and loopback addresses. By default only sources owned
    /// by Root may (SSRF guard, see [`crate::net`]).
    pub allow_private_sources: bool,
    /// Zone every time in the UI is shown and entered in (`TIVIO_TIMEZONE`,
    /// IANA name, default `Europe/Berlin`); stored and sent as UTC (R40).
    pub timezone: jiff::tz::TimeZone,
    /// Further networks that count as the home network
    /// (`TIVIO_HOME_NETWORKS`, CIDR, comma-separated), e.g. an IPv6 prefix;
    /// empty when unset. See [`crate::home`].
    pub home_networks: Vec<ipnet::IpNet>,
    /// Where `/terms` redirects (`TIVIO_TERMS_URL`, an `http(s)` URL;
    /// default [`DEFAULT_TERMS_URL`]). The apps link `<backend_url>/terms`.
    pub terms_url: String,
    /// Where `/privacy` redirects (`TIVIO_PRIVACY_URL`; default
    /// [`DEFAULT_PRIVACY_URL`]).
    pub privacy_url: String,
    /// Where the tile pictures Tivio makes are kept (`TIVIO_TILE_CACHE_DIR`;
    /// unset: `tivio-tiles` in the system's temporary directory). See
    /// [`crate::tile_image`].
    pub tile_cache_dir: Option<PathBuf>,
    /// Where the Mediathek film list is fetched from
    /// (`TIVIO_MEDIATHEK_LIST_URL`, default
    /// [`crate::mediathek::index::DEFAULT_LIST_URL`]); only for tests.
    pub mediathek_list_url: reqwest::Url,
    /// The offline country database (`TIVIO_GEO_DB`, default
    /// [`DEFAULT_GEO_DB`]), for geo restrictions. See [`crate::geo`].
    pub geo_db: PathBuf,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Config> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Reads the configuration through `lookup`; empty values count as unset.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<Config> {
        let optional = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let required =
            |name: &str| optional(name).ok_or_else(|| anyhow!("{name} ist nicht gesetzt"));

        let listen = match optional("TIVIO_LISTEN") {
            Some(value) => value
                .parse()
                .context("TIVIO_LISTEN ist keine gültige Adresse")?,
            None => DEFAULT_LISTEN.parse()?,
        };

        // Tivio checks access tokens with JWT_SECRET (HS256) only. With
        // asymmetric GoTrue keys (JWT_KEYS) every token would be refused.
        if optional("JWT_KEYS")
            .is_some_and(|keys| !keys.chars().filter(|c| !c.is_whitespace()).eq("[]".chars()))
        {
            bail!("Tivio unterstützt nur HS256 (JWT_SECRET); JWT_KEYS muss leer sein");
        }

        Ok(Config {
            database_url: required("DATABASE_URL")?,
            jwt_secret: required("JWT_SECRET")?,
            gotrue_url: required("GOTRUE_URL")?.trim_end_matches('/').to_owned(),
            anon_key: required("ANON_KEY")?,
            service_role_key: required("SERVICE_ROLE_KEY")?,
            gateway_url: required("GATEWAY_URL")?.trim_end_matches('/').to_owned(),
            secret_key: parse_secret_key(&required("TIVIO_SECRET_KEY")?)?,
            public_url: required("TIVIO_PUBLIC_URL")?
                .trim_end_matches('/')
                .to_owned(),
            tmdb_api_key: optional("TMDB_API_KEY"),
            setup_code_file: optional("TIVIO_SETUP_CODE_FILE").map(PathBuf::from),
            listen,
            proxy_hops: match optional("TIVIO_PROXY_HOPS") {
                Some(value) => value
                    .parse()
                    .context("TIVIO_PROXY_HOPS muss eine Zahl von 0 bis 255 sein")?,
                None => DEFAULT_PROXY_HOPS,
            },
            allow_private_sources: match optional("TIVIO_ALLOW_PRIVATE_SOURCES").as_deref() {
                None | Some("false" | "0") => false,
                Some("true" | "1") => true,
                Some(_) => bail!("TIVIO_ALLOW_PRIVATE_SOURCES muss true oder false sein"),
            },
            timezone: {
                let name = optional("TIVIO_TIMEZONE")
                    .unwrap_or_else(|| crate::time::DEFAULT_TIMEZONE.to_owned());
                crate::time::zone(&name).map_err(|_| {
                    anyhow!(
                        "TIVIO_TIMEZONE ist keine bekannte Zeitzone (IANA-Name wie Europe/Berlin)"
                    )
                })?
            },
            home_networks: parse_home_networks(optional("TIVIO_HOME_NETWORKS").as_deref())?,
            terms_url: page_url(
                "TIVIO_TERMS_URL",
                optional("TIVIO_TERMS_URL"),
                DEFAULT_TERMS_URL,
            )?,
            privacy_url: page_url(
                "TIVIO_PRIVACY_URL",
                optional("TIVIO_PRIVACY_URL"),
                DEFAULT_PRIVACY_URL,
            )?,
            tile_cache_dir: optional("TIVIO_TILE_CACHE_DIR").map(PathBuf::from),
            mediathek_list_url: optional("TIVIO_MEDIATHEK_LIST_URL")
                .as_deref()
                .unwrap_or(crate::mediathek::index::DEFAULT_LIST_URL)
                .parse()
                .context("TIVIO_MEDIATHEK_LIST_URL ist keine gültige Adresse")?,
            geo_db: optional("TIVIO_GEO_DB")
                .map_or_else(|| PathBuf::from(DEFAULT_GEO_DB), PathBuf::from),
        })
    }
}

/// `TIVIO_HOME_NETWORKS`: CIDR networks, comma-separated (empty entries
/// are skipped); unset: none.
fn parse_home_networks(value: Option<&str>) -> anyhow::Result<Vec<ipnet::IpNet>> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry.parse().map_err(|_| {
                anyhow!(
                    "TIVIO_HOME_NETWORKS: {entry:?} ist kein Netz in CIDR-Schreibweise (z. B. 2a02:8070::/32)"
                )
            })
        })
        .collect()
}

/// An address of a page the apps link (`/terms`, `/privacy`): an absolute
/// `http(s)` URL; unset: `default`.
fn page_url(name: &str, value: Option<String>, default: &str) -> anyhow::Result<String> {
    let Some(value) = value else {
        return Ok(default.to_owned());
    };
    let value = value.trim();
    match url::Url::parse(value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host().is_some() => {
            Ok(url.to_string())
        }
        _ => bail!("{name} muss eine http(s)-Adresse sein"),
    }
}

fn parse_secret_key(hex_key: &str) -> anyhow::Result<[u8; 32]> {
    if hex_key.len() != 64 {
        bail!("TIVIO_SECRET_KEY muss aus 64 Hex-Zeichen bestehen");
    }
    let mut key = [0u8; 32];
    hex::decode_to_slice(hex_key, &mut key)
        .map_err(|_| anyhow!("TIVIO_SECRET_KEY muss aus 64 Hex-Zeichen bestehen"))?;
    Ok(key)
}

/// Secrets are never printed.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("gotrue_url", &self.gotrue_url)
            .field("gateway_url", &self.gateway_url)
            .field("public_url", &self.public_url)
            .field(
                "tmdb_api_key",
                &self.tmdb_api_key.as_ref().map(|_| "<gesetzt>"),
            )
            .field("setup_code_file", &self.setup_code_file)
            .field("listen", &self.listen)
            .field("proxy_hops", &self.proxy_hops)
            .field("allow_private_sources", &self.allow_private_sources)
            .field("timezone", &self.timezone.iana_name())
            .field("home_networks", &self.home_networks)
            .field("terms_url", &self.terms_url)
            .field("privacy_url", &self.privacy_url)
            .field("tile_cache_dir", &self.tile_cache_dir)
            .field("geo_db", &self.geo_db)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(extra: &[(&str, &str)]) -> HashMap<String, String> {
        let mut vars: HashMap<String, String> = [
            ("DATABASE_URL", "postgres://tivio_app:pw@db:5432/postgres"),
            ("JWT_SECRET", "jwt-secret"),
            ("GOTRUE_URL", "http://auth:9999/"),
            ("ANON_KEY", "anon"),
            ("SERVICE_ROLE_KEY", "service"),
            ("GATEWAY_URL", "http://gateway:8000/"),
            ("TIVIO_SECRET_KEY", &"ab".repeat(32)),
            ("TIVIO_PUBLIC_URL", "https://tivio.example/"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        for (k, v) in extra {
            vars.insert((*k).to_owned(), (*v).to_owned());
        }
        vars
    }

    fn load(vars: &HashMap<String, String>) -> anyhow::Result<Config> {
        Config::from_lookup(|name| vars.get(name).cloned())
    }

    #[test]
    fn reads_required_values_and_defaults() {
        let config = load(&env(&[
            ("TMDB_API_KEY", " "),
            ("TIVIO_SETUP_CODE_FILE", "/config/tivio/setup-code"),
        ]))
        .unwrap();
        assert_eq!(config.secret_key, [0xab; 32]);
        assert_eq!(config.gotrue_url, "http://auth:9999");
        assert_eq!(config.gateway_url, "http://gateway:8000");
        assert_eq!(config.public_url, "https://tivio.example");
        assert_eq!(config.listen, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(config.tmdb_api_key, None);
        assert_eq!(
            config.setup_code_file,
            Some(PathBuf::from("/config/tivio/setup-code"))
        );
        assert_eq!(load(&env(&[])).unwrap().setup_code_file, None);
    }

    #[test]
    fn tile_cache_dir_optional() {
        assert_eq!(load(&env(&[])).unwrap().tile_cache_dir, None);
        let config = load(&env(&[("TIVIO_TILE_CACHE_DIR", "/config/tivio/tiles")])).unwrap();
        assert_eq!(
            config.tile_cache_dir,
            Some(PathBuf::from("/config/tivio/tiles"))
        );
    }

    #[test]
    fn geo_db_default_and_override() {
        assert_eq!(
            load(&env(&[])).unwrap().geo_db,
            PathBuf::from("/usr/share/tivio/dbip-country-lite.mmdb")
        );
        let config = load(&env(&[("TIVIO_GEO_DB", "/data/c.mmdb")])).unwrap();
        assert_eq!(config.geo_db, PathBuf::from("/data/c.mmdb"));
    }

    #[test]
    fn private_sources_off_by_default() {
        assert!(!load(&env(&[])).unwrap().allow_private_sources);
        let on = load(&env(&[("TIVIO_ALLOW_PRIVATE_SOURCES", "true")])).unwrap();
        assert!(on.allow_private_sources);
        assert!(load(&env(&[("TIVIO_ALLOW_PRIVATE_SOURCES", "ja")])).is_err());
    }

    #[test]
    fn proxy_hops_default_and_override() {
        assert_eq!(load(&env(&[])).unwrap().proxy_hops, 1);
        let config = load(&env(&[("TIVIO_PROXY_HOPS", "2")])).unwrap();
        assert_eq!(config.proxy_hops, 2);
        let config = load(&env(&[("TIVIO_PROXY_HOPS", "0")])).unwrap();
        assert_eq!(config.proxy_hops, 0);
        for bad in ["-1", "zwei", "300"] {
            let err = load(&env(&[("TIVIO_PROXY_HOPS", bad)])).unwrap_err();
            assert!(err.to_string().contains("TIVIO_PROXY_HOPS"), "{bad}");
        }
    }

    #[test]
    fn home_networks_parse() {
        assert!(load(&env(&[])).unwrap().home_networks.is_empty());
        let config = load(&env(&[("TIVIO_HOME_NETWORKS", "192.168.0.0/16, fd00::/8")])).unwrap();
        assert_eq!(
            config.home_networks,
            vec![
                "192.168.0.0/16".parse::<ipnet::IpNet>().unwrap(),
                "fd00::/8".parse().unwrap()
            ]
        );
        for bad in ["kaputt", "192.168.0.0/16, x", "10.0.0.1", "2a02:8070::/200"] {
            let err = load(&env(&[("TIVIO_HOME_NETWORKS", bad)])).unwrap_err();
            assert!(err.to_string().contains("TIVIO_HOME_NETWORKS"), "{bad}");
        }
    }

    #[test]
    fn terms_and_privacy_urls_default_and_override() {
        let config = load(&env(&[])).unwrap();
        assert_eq!(config.terms_url, DEFAULT_TERMS_URL);
        assert_eq!(config.privacy_url, DEFAULT_PRIVACY_URL);
        let config = load(&env(&[
            ("TIVIO_TERMS_URL", " https://example.org/agb "),
            ("TIVIO_PRIVACY_URL", "http://example.org/datenschutz?x=1"),
        ]))
        .unwrap();
        assert_eq!(config.terms_url, "https://example.org/agb");
        assert_eq!(config.privacy_url, "http://example.org/datenschutz?x=1");
        for bad in [
            "example.org/agb",
            "javascript:alert(1)",
            "ftp://example.org/",
            "/agb",
        ] {
            let err = load(&env(&[("TIVIO_TERMS_URL", bad)])).unwrap_err();
            assert!(err.to_string().contains("TIVIO_TERMS_URL"), "{bad}");
            let err = load(&env(&[("TIVIO_PRIVACY_URL", bad)])).unwrap_err();
            assert!(err.to_string().contains("TIVIO_PRIVACY_URL"), "{bad}");
        }
    }

    #[test]
    fn gateway_url_is_required() {
        let mut vars = env(&[]);
        vars.remove("GATEWAY_URL");
        let err = load(&vars).unwrap_err();
        assert_eq!(err.to_string(), "GATEWAY_URL ist nicht gesetzt");
        vars.insert("GATEWAY_URL".to_owned(), "  ".to_owned());
        assert!(load(&vars).is_err());
    }

    #[test]
    fn gateway_url_can_be_overridden() {
        let config = load(&env(&[("GATEWAY_URL", "http://127.0.0.1:8000/")])).unwrap();
        assert_eq!(config.gateway_url, "http://127.0.0.1:8000");
    }

    #[test]
    fn timezone_default_override_and_invalid() {
        let config = load(&env(&[])).unwrap();
        assert_eq!(config.timezone.iana_name(), Some("Europe/Berlin"));
        let config = load(&env(&[("TIVIO_TIMEZONE", "America/New_York")])).unwrap();
        assert_eq!(config.timezone.iana_name(), Some("America/New_York"));
        for bad in ["Mars/Olympus", "Berlin", "Europe/../etc"] {
            let err = load(&env(&[("TIVIO_TIMEZONE", bad)])).unwrap_err();
            assert!(err.to_string().contains("TIVIO_TIMEZONE"), "{bad}");
        }
    }

    #[test]
    fn jwt_keys_must_be_empty() {
        for ok in ["", " ", "[]", " [ ] "] {
            assert!(load(&env(&[("JWT_KEYS", ok)])).is_ok(), "{ok:?}");
        }
        for bad in [r#"[{"kty":"oct","k":"x"}]"#, "{}", "x"] {
            let err = load(&env(&[("JWT_KEYS", bad)])).unwrap_err();
            assert_eq!(
                err.to_string(),
                "Tivio unterstützt nur HS256 (JWT_SECRET); JWT_KEYS muss leer sein",
                "{bad}"
            );
        }
    }

    #[test]
    fn listen_can_be_overridden() {
        let config = load(&env(&[("TIVIO_LISTEN", "127.0.0.1:9000")])).unwrap();
        assert_eq!(config.listen, "127.0.0.1:9000".parse().unwrap());
    }

    #[test]
    fn rejects_bad_secret_key() {
        for bad in ["ab", &"zz".repeat(32), &"ab".repeat(33)] {
            let err = load(&env(&[("TIVIO_SECRET_KEY", bad)])).unwrap_err();
            assert!(err.to_string().contains("TIVIO_SECRET_KEY"));
        }
    }

    #[test]
    fn rejects_missing_values() {
        let mut vars = env(&[]);
        vars.remove("SERVICE_ROLE_KEY");
        assert!(
            load(&vars)
                .unwrap_err()
                .to_string()
                .contains("SERVICE_ROLE_KEY")
        );
    }

    #[test]
    fn debug_hides_secrets() {
        let config = load(&env(&[("TMDB_API_KEY", "tmdb-secret")])).unwrap();
        let debug = format!("{config:?}");
        for secret in [
            "jwt-secret",
            "anon",
            "service",
            "tmdb-secret",
            "abab",
            "pw@",
        ] {
            assert!(!debug.contains(secret), "{debug}");
        }
    }
}
