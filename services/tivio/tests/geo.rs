//! The device country through the real `AppState` (no database file).

mod common;

use std::net::IpAddr;

fn ip(s: &str) -> Option<IpAddr> {
    Some(s.parse().unwrap())
}

#[tokio::test]
async fn home_address_is_in_the_server_country() {
    // The pool is lazy and unreachable: the country falls back to `DE`.
    let state = common::lazy_state("http://127.0.0.1:9");
    let server = tivio::locale::country(&state).await;
    assert_eq!(
        tivio::geo::device_country(&state, ip("192.168.1.20")).await,
        Some(server.clone())
    );
    assert_eq!(
        tivio::geo::device_country(&state, ip("::ffff:10.0.0.2")).await,
        Some(server)
    );
}

#[tokio::test]
async fn unknown_device_and_missing_database_give_none() {
    let state = common::lazy_state("http://127.0.0.1:9");
    assert_eq!(tivio::geo::device_country(&state, None).await, None);
    assert_eq!(
        tivio::geo::device_country(&state, ip("8.8.8.8")).await,
        None
    );
}
