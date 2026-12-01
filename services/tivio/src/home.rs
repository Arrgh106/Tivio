//! Home network detection: does a device address belong to the household?
//!
//! Home is a private address (IPv4 RFC 1918, IPv6 ULA `fc00::/7`), one of the
//! own public IPs (the DNS answer for the host of `TIVIO_PUBLIC_URL`: devices
//! at home that reach Tivio through the router come from it) or a network
//! from `TIVIO_HOME_NETWORKS`. Loopback, link-local and CGNAT addresses are
//! not home. An unknown device address (`None`) is never home.
//!
//! The own public IPs are resolved at start and every few minutes
//! ([`HomeNet::spawn_refresh`]); a failed resolution keeps the last known
//! ones. Client addresses are never logged.

use std::io;
use std::net::IpAddr;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use ipnet::IpNet;

/// How long one resolution of the own host may take.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct HomeNet {
    extra: Vec<IpNet>,
    own_ips: RwLock<Vec<IpAddr>>,
}

impl HomeNet {
    pub fn new(extra: Vec<IpNet>) -> HomeNet {
        HomeNet {
            extra,
            own_ips: RwLock::new(Vec::new()),
        }
    }

    /// Whether the device address belongs to the home network.
    pub fn is_home(&self, ip: Option<IpAddr>) -> bool {
        let Some(ip) = ip.map(|ip| ip.to_canonical()) else {
            return false;
        };
        let private = match ip {
            IpAddr::V4(v4) => v4.is_private(),
            IpAddr::V6(v6) => v6.is_unique_local(),
        };
        private
            || self.extra.iter().any(|net| net.contains(&ip))
            || self
                .own_ips
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&ip)
    }

    /// Replaces the own public IPs. Loopback, link-local and unspecified
    /// addresses are dropped (e.g. `localhost` as the public host): they
    /// never count as home.
    pub fn set_own_ips(&self, ips: Vec<IpAddr>) {
        let ips = ips
            .into_iter()
            .map(|ip| ip.to_canonical())
            .filter(|ip| !ip.is_loopback() && !ip.is_unspecified() && !is_link_local(*ip))
            .collect();
        *self.own_ips.write().unwrap_or_else(PoisonError::into_inner) = ips;
    }

    /// Whether own public IPs are known: the list is not empty (a resolution
    /// gave at least one usable address).
    pub fn own_ips_known(&self) -> bool {
        !self
            .own_ips
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// One resolution of `host` through `resolve`: an answer with addresses
    /// replaces the own IPs, an error or an empty answer keeps them.
    pub fn refresh_once(&self, host: &str, resolve: impl FnOnce(&str) -> io::Result<Vec<IpAddr>>) {
        match resolve(host) {
            Ok(ips) if !ips.is_empty() => self.set_own_ips(ips),
            Ok(_) => tracing::warn!(
                host,
                "Eigene öffentliche Adresse: keine Adressen im DNS; die bisherigen bleiben"
            ),
            Err(e) => tracing::warn!(
                host,
                error = %e,
                "Eigene öffentliche Adresse nicht auflösbar; die bisherigen bleiben"
            ),
        }
    }

    /// Resolves `host` now and then every `every` in the background.
    pub fn spawn_refresh(self: Arc<Self>, host: String, every: Duration) {
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(every);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticks.tick().await;
                let answer = resolve(&host).await;
                self.refresh_once(&host, |_| answer);
            }
        });
    }
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    }
}

/// The addresses of `host` (port 443 only because the lookup needs one).
async fn resolve(host: &str) -> io::Result<Vec<IpAddr>> {
    match tokio::time::timeout(RESOLVE_TIMEOUT, tokio::net::lookup_host((host, 443))).await {
        Ok(addrs) => Ok(addrs?.map(|addr| addr.ip()).collect()),
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Zeitüberschreitung",
        )),
    }
}

/// The host of the public URL as [`HomeNet::spawn_refresh`] resolves it
/// (IPv6 literals without brackets); `None` for an unusable URL.
pub fn public_host(public_url: &str) -> Option<String> {
    match url::Url::parse(public_url).ok()?.host()? {
        url::Host::Domain(domain) => Some(domain.to_owned()),
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        url::Host::Ipv6(ip) => Some(ip.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(addr: &str) -> Option<IpAddr> {
        Some(addr.parse().unwrap())
    }

    #[test]
    fn private_and_ula_are_home() {
        let home = HomeNet::new(Vec::new());
        for addr in [
            "192.168.1.5",
            "10.0.0.1",
            "172.16.3.4",
            "fd00::1",
            "::ffff:192.168.1.5",
        ] {
            assert!(home.is_home(ip(addr)), "{addr}");
        }
        for addr in [
            "100.64.0.1",
            "8.8.8.8",
            "2001:db8::1",
            "127.0.0.1",
            "::1",
            "169.254.1.1",
            "fe80::1",
        ] {
            assert!(!home.is_home(ip(addr)), "{addr}");
        }
        assert!(!home.is_home(None));
        assert!(!home.own_ips_known());
    }

    #[test]
    fn own_public_ip_is_home() {
        let home = HomeNet::new(Vec::new());
        home.set_own_ips(vec!["84.158.78.217".parse().unwrap()]);
        assert!(home.own_ips_known());
        assert!(home.is_home(ip("84.158.78.217")));
        assert!(!home.is_home(ip("84.158.78.218")));
    }

    #[test]
    fn own_ips_skip_loopback_link_local_and_unspecified() {
        let home = HomeNet::new(Vec::new());
        home.set_own_ips(
            [
                "127.0.0.1",
                "::1",
                "169.254.1.1",
                "0.0.0.0",
                "84.158.78.217",
            ]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect(),
        );
        assert!(home.own_ips_known());
        assert!(home.is_home(ip("84.158.78.217")));
        for addr in ["127.0.0.1", "::1", "169.254.1.1", "0.0.0.0"] {
            assert!(!home.is_home(ip(addr)), "{addr}");
        }
        home.set_own_ips(
            ["127.0.0.1", "::1", "fe80::1", "::"]
                .iter()
                .map(|a| a.parse().unwrap())
                .collect(),
        );
        assert!(!home.own_ips_known());
        assert!(!home.is_home(ip("127.0.0.1")));
    }

    #[test]
    fn extra_networks_add() {
        let home = HomeNet::new(vec!["2a02:8070::/32".parse().unwrap()]);
        assert!(home.is_home(ip("2a02:8070::5")));
        assert!(!home.is_home(ip("2a02:8071::5")));
        assert!(home.is_home(ip("192.168.1.5")));
    }

    #[test]
    fn refresh_failure_keeps_last_known_ips() {
        let home = HomeNet::new(Vec::new());
        home.refresh_once("tivio.example", |host| {
            assert_eq!(host, "tivio.example");
            Ok(vec!["84.158.78.217".parse().unwrap()])
        });
        assert!(home.is_home(ip("84.158.78.217")));
        home.refresh_once("tivio.example", |_| Err(io::Error::other("DNS weg")));
        assert!(home.own_ips_known());
        assert!(home.is_home(ip("84.158.78.217")));
        // An empty answer is no answer either.
        home.refresh_once("tivio.example", |_| Ok(Vec::new()));
        assert!(home.is_home(ip("84.158.78.217")));
        // A new answer replaces the list.
        home.refresh_once("tivio.example", |_| {
            Ok(vec!["84.158.78.218".parse().unwrap()])
        });
        assert!(home.is_home(ip("84.158.78.218")));
        assert!(!home.is_home(ip("84.158.78.217")));
    }

    #[test]
    fn public_host_of_url() {
        assert_eq!(
            public_host("https://tivio.example").as_deref(),
            Some("tivio.example")
        );
        assert_eq!(
            public_host("http://192.168.1.10:8080").as_deref(),
            Some("192.168.1.10")
        );
        assert_eq!(
            public_host("http://[2001:db8::1]:8080").as_deref(),
            Some("2001:db8::1")
        );
        assert_eq!(public_host("kein url"), None);
    }
}
