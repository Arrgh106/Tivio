//! `tivio healthcheck`: the container's health probe. The runtime image has
//! no shell, curl or wget, so the binary asks itself: `GET /manage/healthz`
//! on its own listen port, exit code 0 only for HTTP 200.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, bail};

/// Address to probe for a listen address: an unspecified address
/// (`0.0.0.0`, `::`) is reached through loopback.
pub fn probe_addr(listen: SocketAddr) -> SocketAddr {
    let ip = match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    SocketAddr::new(ip, listen.port())
}

/// `TIVIO_LISTEN` as the service reads it (default [`crate::config::DEFAULT_LISTEN`]).
pub fn listen_from_env() -> anyhow::Result<SocketAddr> {
    match std::env::var("TIVIO_LISTEN") {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse()
            .context("TIVIO_LISTEN ist keine gültige Adresse"),
        _ => Ok(crate::config::DEFAULT_LISTEN.parse()?),
    }
}

/// One HTTP/1.0 request to `/manage/healthz`; `Ok` only for status 200.
pub fn check(addr: SocketAddr, timeout: Duration) -> anyhow::Result<()> {
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .with_context(|| format!("keine Verbindung zu {addr}"))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.write_all(
        b"GET /manage/healthz HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )?;
    let mut head = Vec::new();
    let mut buf = [0u8; 256];
    while !head.contains(&b'\n') && head.len() < 1024 {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&head);
    let status = line
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("");
    if status != "200" {
        bail!("/manage/healthz antwortet mit {status:?}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    fn serve_once(answer: &'static [u8]) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = [0u8; 512];
            let n = conn.read(&mut request).unwrap();
            assert!(request[..n].starts_with(b"GET /manage/healthz HTTP/1.0\r\n"));
            conn.write_all(answer).unwrap();
        });
        addr
    }

    #[test]
    fn ok_for_200() {
        let addr = serve_once(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok");
        check(addr, Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn error_for_503() {
        let addr = serve_once(b"HTTP/1.1 503 Service Unavailable\r\n\r\n");
        let err = check(addr, Duration::from_secs(2)).unwrap_err();
        assert!(err.to_string().contains("503"), "{err}");
    }

    #[test]
    fn error_without_listener() {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        assert!(check(addr, Duration::from_secs(2)).is_err());
    }

    #[test]
    fn unspecified_listen_is_probed_on_loopback() {
        assert_eq!(
            probe_addr("0.0.0.0:8080".parse().unwrap()),
            "127.0.0.1:8080".parse().unwrap()
        );
        assert_eq!(
            probe_addr("[::]:9000".parse().unwrap()),
            "[::1]:9000".parse().unwrap()
        );
        assert_eq!(
            probe_addr("10.1.2.3:8080".parse().unwrap()),
            "10.1.2.3:8080".parse().unwrap()
        );
    }
}
