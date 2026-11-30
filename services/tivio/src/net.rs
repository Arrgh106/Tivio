//! Outbound HTTP to media servers with an SSRF guard.
//!
//! Sources of user accounts may only reach public addresses (only sources of
//! the Root account may reach the home network):
//! their clients use [`GuardedResolver`], which drops every non-public
//! address *after* DNS resolution, so the address that is connected to is the
//! one that was checked (no DNS rebinding window). IP literals in URLs never
//! reach a resolver; [`check_url`] rejects those, and every provider function
//! calls it before its first request. Redirects are never followed and
//! system proxies are ignored (a proxy would resolve the name itself).

use std::error::Error as StdError;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, Url, redirect};

/// Which addresses a server-side request may reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetPolicy {
    /// Public addresses only (sources of user accounts, TMDB).
    Public,
    /// Any address (sources of the Root account, or
    /// `TIVIO_ALLOW_PRIVATE_SOURCES`).
    AllowPrivate,
}

impl NetPolicy {
    /// The policy for a source: private addresses only for sources of the
    /// Root account (`root_source`, i.e. no owning account), unless the
    /// instance explicitly allows them for everyone. No user account is
    /// privileged here.
    pub fn for_owner(root_source: bool, allow_private_sources: bool) -> NetPolicy {
        if root_source || allow_private_sources {
            NetPolicy::AllowPrivate
        } else {
            NetPolicy::Public
        }
    }
}

/// The target address is not allowed under [`NetPolicy::Public`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blocked;

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Adresse nicht erlaubt")
    }
}

impl StdError for Blocked {}

/// Whether `ip` is anything but a public unicast address: loopback,
/// unspecified, private (RFC 1918), CGNAT (100.64.0.0/10), link-local,
/// unique local (fc00::/7), multicast, broadcast, documentation and reserved
/// ranges, and IPv4-mapped/compatible IPv6 forms of all of these.
pub fn is_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => blocked_v4(v4),
        IpAddr::V6(v6) => blocked_v6(v6),
    }
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 198 && (b == 18 || b == 19)) // benchmarking
        || a >= 240 // reserved
}

fn blocked_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return blocked_v4(v4);
    }
    let seg = ip.segments();
    // IPv4-compatible (::a.b.c.d, deprecated) and NAT64 (64:ff9b::/96).
    if seg[..6] == [0, 0, 0, 0, 0, 0] || seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        let v4 = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            seg[6] as u8,
            (seg[7] >> 8) as u8,
            seg[7] as u8,
        );
        return blocked_v4(v4);
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg[0] & 0xfe00) == 0xfc00 // unique local fc00::/7
        || (seg[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (seg[0] & 0xffc0) == 0xfec0 // site-local fec0::/10 (deprecated)
        || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation
}

/// Rejects a URL whose host is a non-public IP literal under
/// [`NetPolicy::Public`]; host names are checked by the resolver.
pub fn check_url(url: &Url, policy: NetPolicy) -> Result<(), Blocked> {
    if policy == NetPolicy::AllowPrivate {
        return Ok(());
    }
    let blocked = match url.host() {
        Some(url::Host::Ipv4(ip)) => blocked_v4(ip),
        Some(url::Host::Ipv6(ip)) => blocked_v6(ip),
        Some(url::Host::Domain(_)) => false,
        None => true,
    };
    if blocked { Err(Blocked) } else { Ok(()) }
}

/// Whether an error (or any of its sources) is a [`Blocked`].
pub fn is_blocked_error(error: &(dyn StdError + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(e) = current {
        if e.is::<Blocked>() {
            return true;
        }
        current = e.source();
    }
    false
}

/// Whether an `anyhow` error chain contains a [`Blocked`].
pub fn is_blocked_anyhow(error: &anyhow::Error) -> bool {
    error.chain().any(is_blocked_error)
}

/// Resolves with the system resolver and keeps only public addresses.
struct GuardedResolver;

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let resolved = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let allowed: Vec<SocketAddr> = resolved.filter(|a| !is_blocked(a.ip())).collect();
            if allowed.is_empty() {
                return Err(Box::new(Blocked) as Box<dyn StdError + Send + Sync>);
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// An HTTP client for media-server requests under `policy`. Never follows
/// redirects (the credentials would travel along).
pub fn client(policy: NetPolicy, timeout: Duration) -> Client {
    let builder = Client::builder()
        .timeout(timeout)
        .redirect(redirect::Policy::none());
    let builder = match policy {
        NetPolicy::Public => builder.no_proxy().dns_resolver(Arc::new(GuardedResolver)),
        NetPolicy::AllowPrivate => builder,
    };
    builder.build().expect("reqwest client")
}

/// Clients kept per [`Clients`] at most; past that the oldest is dropped (it
/// is rebuilt on its next use). The service runs one runtime, so it keeps at
/// most two (one per policy); the bound is for the tests, one runtime each.
const MAX_RUNTIME_CLIENTS: usize = 32;

/// One lazily built client per policy and tokio runtime.
///
/// A client's pool keeps keep-alive connections whose I/O runs as a task on
/// the runtime that opened them. A request from another runtime can pick such
/// a connection up and then fails ("runtime dropped the dispatch task") when
/// that runtime shuts down mid-request. The service runs one runtime, so this
/// is one shared client per policy; every `#[tokio::test]` (own runtime) gets
/// its own clients and never sees another test's connections.
pub struct Clients {
    clients: std::sync::Mutex<Vec<ClientEntry>>,
    timeout: Duration,
}

impl Clients {
    pub const fn new(timeout: Duration) -> Clients {
        Clients {
            clients: std::sync::Mutex::new(Vec::new()),
            timeout,
        }
    }

    /// The client for `policy` on the current runtime (a cheap handle). A
    /// missing one is built outside the lock (building loads the system's
    /// TLS roots and can take a while); when another thread inserted one in
    /// the meantime, that one is used and the new one dropped.
    pub fn get(&self, policy: NetPolicy) -> Client {
        let runtime = tokio::runtime::Handle::try_current().ok().map(|h| h.id());
        if let Some(c) = Self::find(&self.lock(), runtime, policy) {
            return c;
        }
        let built = client(policy, self.timeout);
        let mut clients = self.lock();
        if let Some(c) = Self::find(&clients, runtime, policy) {
            return c;
        }
        if clients.len() >= MAX_RUNTIME_CLIENTS {
            clients.remove(0);
        }
        clients.push((runtime, policy, built.clone()));
        built
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<ClientEntry>> {
        self.clients.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn find(
        clients: &[ClientEntry],
        runtime: Option<tokio::runtime::Id>,
        policy: NetPolicy,
    ) -> Option<Client> {
        clients
            .iter()
            .find(|(r, p, _)| *r == runtime && *p == policy)
            .map(|(_, _, c)| c.clone())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().len()
    }
}

/// One kept client: the runtime it belongs to, its policy, the client.
type ClientEntry = (Option<tokio::runtime::Id>, NetPolicy, Client);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_root_sources_reach_private_addresses() {
        assert_eq!(NetPolicy::for_owner(true, false), NetPolicy::AllowPrivate);
        assert_eq!(NetPolicy::for_owner(false, false), NetPolicy::Public);
        assert_eq!(NetPolicy::for_owner(false, true), NetPolicy::AllowPrivate);
    }

    #[test]
    fn non_public_addresses_are_blocked() {
        for ip in [
            "127.0.0.1",
            "127.8.9.10",
            "0.0.0.0",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.3.28",
            "100.64.0.1",
            "100.127.255.254",
            "169.254.169.254",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a9fe:a9fe",
        ] {
            assert!(is_blocked(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "172.32.0.1",
            "2a00:1450:4001::200e",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_blocked(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn ip_literals_checked_only_for_public_policy() {
        for url in [
            "http://127.0.0.1:8096",
            "http://[::1]/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://192.168.3.28:8096/jellyfin",
            "http://[::ffff:7f00:1]/",
        ] {
            let url: Url = url.parse().unwrap();
            assert_eq!(check_url(&url, NetPolicy::Public), Err(Blocked), "{url}");
            assert_eq!(check_url(&url, NetPolicy::AllowPrivate), Ok(()), "{url}");
        }
        let url: Url = "https://jelly.example.de".parse().unwrap();
        assert_eq!(check_url(&url, NetPolicy::Public), Ok(()));
    }

    #[tokio::test]
    async fn resolver_blocks_names_of_private_addresses() {
        let client = client(NetPolicy::Public, Duration::from_secs(5));
        let err = client
            .get("http://localhost:9/")
            .send()
            .await
            .expect_err("localhost must be blocked");
        assert!(is_blocked_error(&err), "{err:?}");
    }

    #[test]
    fn clients_one_per_policy_and_runtime_under_contention() {
        let clients = Arc::new(Clients::new(Duration::from_secs(1)));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let tasks: Vec<_> = (0..32)
                .map(|i| {
                    let clients = clients.clone();
                    tokio::spawn(async move {
                        let policy = if i % 2 == 0 {
                            NetPolicy::Public
                        } else {
                            NetPolicy::AllowPrivate
                        };
                        clients.get(policy);
                    })
                })
                .collect();
            for task in tasks {
                task.await.expect("task");
            }
        });
        assert_eq!(clients.len(), 2, "one client per policy on one runtime");
        let other = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        other.block_on(async {
            clients.get(NetPolicy::Public);
            clients.get(NetPolicy::Public);
        });
        assert_eq!(clients.len(), 3, "another runtime gets its own client");
    }
}
