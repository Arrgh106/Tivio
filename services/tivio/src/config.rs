//! Configuration from environment variables.

use std::fmt;
use std::net::SocketAddr;

use anyhow::{Context, anyhow, bail};
use ipnet::IpNet;

const DEFAULT_LISTEN: &str = "0.0.0.0:8080";
/// Private networks and loopback: the reverse proxies in front of the service.
const DEFAULT_TRUSTED_PROXIES: &str =
    "10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,127.0.0.0/8,::1/128,fc00::/7";

pub struct Config {
    pub database_url: String,
    pub jwt_secret: String,
    /// GoTrue base URL without trailing slash, e.g. `http://auth:9999`.
    pub gotrue_url: String,
    pub anon_key: String,
    pub service_role_key: String,
    /// AES-256-GCM key for stored credentials and the session cookie.
    pub secret_key: [u8; 32],
    pub public_url: String,
    pub tmdb_api_key: Option<String>,
    pub bootstrap_admin_email: Option<String>,
    pub listen: SocketAddr,
    /// Proxies whose `X-Forwarded-For` is believed (TIVIO_TRUSTED_PROXIES).
    pub trusted_proxies: Vec<IpNet>,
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

        Ok(Config {
            database_url: required("DATABASE_URL")?,
            jwt_secret: required("JWT_SECRET")?,
            gotrue_url: required("GOTRUE_URL")?.trim_end_matches('/').to_owned(),
            anon_key: required("ANON_KEY")?,
            service_role_key: required("SERVICE_ROLE_KEY")?,
            secret_key: parse_secret_key(&required("TIVIO_SECRET_KEY")?)?,
            public_url: required("TIVIO_PUBLIC_URL")?
                .trim_end_matches('/')
                .to_owned(),
            tmdb_api_key: optional("TMDB_API_KEY"),
            bootstrap_admin_email: optional("TIVIO_BOOTSTRAP_ADMIN_EMAIL"),
            listen,
            trusted_proxies: parse_proxies(
                optional("TIVIO_TRUSTED_PROXIES")
                    .as_deref()
                    .unwrap_or(DEFAULT_TRUSTED_PROXIES),
            )?,
        })
    }
}

fn parse_proxies(list: &str) -> anyhow::Result<Vec<IpNet>> {
    list.split(',')
        .map(str::trim)
        .filter(|cidr| !cidr.is_empty())
        .map(|cidr| {
            cidr.parse()
                .with_context(|| format!("TIVIO_TRUSTED_PROXIES: ungültiges Netz {cidr}"))
        })
        .collect()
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
            .field("public_url", &self.public_url)
            .field(
                "tmdb_api_key",
                &self.tmdb_api_key.as_ref().map(|_| "<gesetzt>"),
            )
            .field("bootstrap_admin_email", &self.bootstrap_admin_email)
            .field("listen", &self.listen)
            .field("trusted_proxies", &self.trusted_proxies)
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
            ("TIVIO_BOOTSTRAP_ADMIN_EMAIL", "a@b.de"),
        ]))
        .unwrap();
        assert_eq!(config.secret_key, [0xab; 32]);
        assert_eq!(config.gotrue_url, "http://auth:9999");
        assert_eq!(config.public_url, "https://tivio.example");
        assert_eq!(config.listen, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(config.tmdb_api_key, None);
        assert_eq!(config.bootstrap_admin_email.as_deref(), Some("a@b.de"));
    }

    #[test]
    fn trusted_proxies_default_and_override() {
        let config = load(&env(&[])).unwrap();
        assert_eq!(config.trusted_proxies.len(), 6);
        assert!(
            config
                .trusted_proxies
                .iter()
                .any(|n| n.contains(&"172.18.0.5".parse::<std::net::IpAddr>().unwrap()))
        );
        let config = load(&env(&[("TIVIO_TRUSTED_PROXIES", "10.1.0.0/16, ::1/128")])).unwrap();
        assert_eq!(
            config.trusted_proxies,
            vec![
                "10.1.0.0/16".parse::<IpNet>().unwrap(),
                "::1/128".parse().unwrap()
            ]
        );
        assert!(load(&env(&[("TIVIO_TRUSTED_PROXIES", "kein-netz")])).is_err());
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
