//! TVDB episode → TMDB numbers (`tivio::tmdb_episode_map`): Xtream
//! providers number episodes like TMDB, so a request by fixed TVDB id is
//! looked up in TMDB's season list by air date (a day either way), a tie
//! by position; a pilot TMDB holds as one episode takes both TVDB parts.
//!
//! The season lists are cached per TMDB series: every test uses its own.

use std::sync::Arc;

use serde_json::{Value, json};
use tivio::net::NetPolicy;
use tivio::tmdb::{ScopedTmdb, Tmdb};
use tivio::tmdb_episode_map::{Mapping, map_with};
use tivio::tvdb::Episode;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ep(id: u64, season: u32, number: u32, aired: Option<&str>) -> Episode {
    Episode {
        id,
        season,
        number,
        absolute: None,
        name: None,
        aired: aired.map(str::to_owned),
        overview: None,
        image: None,
        runtime: None,
    }
}

/// SG-1 season 1 in TVDB's aired order: the pilot in two parts on one day.
fn aired_s1() -> Vec<Episode> {
    vec![
        ep(85750, 1, 1, Some("1997-07-27")),
        ep(85751, 1, 2, Some("1997-07-27")),
        ep(85752, 1, 3, Some("1997-08-01")),
        ep(85753, 1, 4, Some("1997-08-08")),
    ]
}

fn tmdb_at(server: &MockServer, key: Option<&str>) -> ScopedTmdb {
    Arc::new(Tmdb::with_base_url(
        None,
        server.uri().parse().unwrap(),
        NetPolicy::AllowPrivate,
    ))
    .scoped(key.map(str::to_owned))
}

/// TMDB's season `season` of series `series` with `(number, air date)`.
async fn season(server: &MockServer, series: u64, season: u32, eps: &[(u32, Option<&str>)]) {
    let episodes: Vec<Value> = eps
        .iter()
        .map(|(n, d)| json!({"episode_number": n, "season_number": season, "air_date": d}))
        .collect();
    Mock::given(method("GET"))
        .and(path(format!("/3/tv/{series}/season/{season}")))
        .and(query_param("api_key", "K"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"episodes": episodes})))
        .mount(server)
        .await;
}

async fn mapped(tmdb: &ScopedTmdb, series: u64, list: &[Episode]) -> Vec<Mapping> {
    let mut out = Vec::new();
    for e in list {
        out.push(map_with(tmdb, series, e, list).await);
    }
    out
}

/// TMDB holds the pilot as one episode: both TVDB parts map to TMDB S1E1,
/// the rest moves up by one.
#[tokio::test]
async fn merged_pilot_takes_both_parts() {
    let server = MockServer::start().await;
    season(
        &server,
        4629,
        1,
        &[
            (1, Some("1997-07-27")),
            (2, Some("1997-08-01")),
            (3, Some("1997-08-08")),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    assert_eq!(
        mapped(&tmdb, 4629, &aired_s1()).await,
        [m(1, 1), m(1, 1), m(1, 2), m(1, 3)]
    );
    // The DVD-only record of the double episode (not in the aired list)
    // maps by its own air date.
    let dvd_double = ep(7497869, 1, 1, Some("1997-07-27"));
    assert_eq!(
        map_with(&tmdb, 4629, &dvd_double, &aired_s1()).await,
        m(1, 1)
    );
}

/// TMDB keeps both parts on the same day: the position within the day
/// decides; a date a day off (time zone) still matches.
#[tokio::test]
async fn tie_by_position_and_a_day_off() {
    let server = MockServer::start().await;
    season(
        &server,
        4630,
        1,
        &[
            (1, Some("1997-07-27")),
            (2, Some("1997-07-27")),
            (3, Some("1997-08-02")),
            (4, Some("1997-08-08")),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    assert_eq!(
        mapped(&tmdb, 4630, &aired_s1()).await,
        [m(1, 1), m(1, 2), m(1, 3), m(1, 4)]
    );
}

/// Unclear (no numbers at all): a tie positions cannot settle, an episode
/// without air date, a date TMDB does not have. No mapping (aired numbers
/// count): a season TMDB does not know, no key.
#[tokio::test]
async fn no_mapping_without_a_clear_date() {
    let server = MockServer::start().await;
    season(
        &server,
        4631,
        1,
        &[
            (1, Some("1997-07-27")),
            (2, Some("1997-07-27")),
            (3, Some("1997-07-27")),
            (4, Some("1997-08-08")),
            (5, None),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list = aired_s1();
    // Three on TMDB's day, two on TVDB's: the positions do not fit.
    assert_eq!(
        map_with(&tmdb, 4631, &list[1], &list).await,
        Mapping::Unclear
    );
    let undated = ep(1, 1, 9, None);
    assert_eq!(
        map_with(&tmdb, 4631, &undated, &list).await,
        Mapping::Unclear
    );
    let unknown_day = ep(2, 1, 9, Some("2001-01-01"));
    assert_eq!(
        map_with(&tmdb, 4631, &unknown_day, &list).await,
        Mapping::Unclear
    );
    // Season 2 is not mocked: TMDB answers 404.
    let season_2 = ep(3, 2, 1, Some("1998-06-26"));
    assert_eq!(
        map_with(&tmdb, 4631, &season_2, &list).await,
        Mapping::NoMapping
    );
    assert_eq!(
        map_with(&tmdb_at(&server, None), 4632, &list[0], &list).await,
        Mapping::NoMapping
    );
}

/// A season list is fetched once and then served from the cache.
#[tokio::test]
async fn season_list_is_cached() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/tv/4633/season/1"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"episodes": [
                {"episode_number": 1, "air_date": "1997-07-27"},
                {"episode_number": 2, "air_date": "1997-08-01"}
            ]})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list = aired_s1();
    assert_eq!(map_with(&tmdb, 4633, &list[0], &list).await, m(1, 1));
    assert_eq!(map_with(&tmdb, 4633, &list[2], &list).await, m(1, 2));
}

fn m(season: u32, episode: u32) -> Mapping {
    Mapping::Mapped((season, episode))
}

/// TMDB lists part 2 of the pilot a day after part 1: it is TMDB's E2, not
/// a merged E1 (TMDB's next episode is not accounted for otherwise).
#[tokio::test]
async fn part_two_a_day_later_is_its_own_episode() {
    let server = MockServer::start().await;
    season(
        &server,
        4634,
        1,
        &[
            (1, Some("1997-07-27")),
            (2, Some("1997-07-28")),
            (3, Some("1997-08-01")),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list = aired_s1();
    assert_eq!(map_with(&tmdb, 4634, &list[0], &list).await, m(1, 1));
    assert_eq!(map_with(&tmdb, 4634, &list[1], &list).await, m(1, 2));
    assert_eq!(map_with(&tmdb, 4634, &list[2], &list).await, m(1, 3));
}

/// A binge season TMDB counts differently (one episode fewer that day):
/// unclear, never a neighbour by aired numbers.
#[tokio::test]
async fn binge_count_mismatch_is_unclear() {
    let server = MockServer::start().await;
    season(
        &server,
        4635,
        1,
        &[
            (1, Some("2020-03-01")),
            (2, Some("2020-03-01")),
            (3, Some("2020-03-01")),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list: Vec<Episode> = (1..=4)
        .map(|n| ep(6000 + u64::from(n), 1, n, Some("2020-03-01")))
        .collect();
    for e in &list {
        assert_eq!(map_with(&tmdb, 4635, e, &list).await, Mapping::Unclear);
    }
}

/// TMDB fails on the season list: a failure, not an unclear match.
#[tokio::test]
async fn season_list_failure_is_failed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/3/tv/4636/season/1"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list = aired_s1();
    assert_eq!(
        map_with(&tmdb, 4636, &list[2], &list).await,
        Mapping::Failed
    );
}

/// A daily show (one episode a day): TMDB with the same dates maps each
/// episode by its position among its neighbours.
#[tokio::test]
async fn daily_show_maps_by_position() {
    let server = MockServer::start().await;
    season(
        &server,
        4637,
        1,
        &[
            (1, Some("2020-01-06")),
            (2, Some("2020-01-07")),
            (3, Some("2020-01-08")),
            (4, Some("2020-01-09")),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list: Vec<Episode> = (1..=4)
        .map(|n| {
            ep(
                7000 + u64::from(n),
                1,
                n,
                Some(&format!("2020-01-0{}", n + 5)),
            )
        })
        .collect();
    assert_eq!(
        mapped(&tmdb, 4637, &list).await,
        [m(1, 1), m(1, 2), m(1, 3), m(1, 4)]
    );
}

/// A daily show TMDB dates a day later than TVDB: a day either way would
/// pick the neighbour (TVDB E2 on TMDB E1's day), so every episode is
/// unclear (no Xtream stream rather than a wrong episode).
#[tokio::test]
async fn daily_show_shifted_by_a_day_is_unclear() {
    let server = MockServer::start().await;
    season(
        &server,
        4638,
        1,
        &[
            (1, Some("2020-01-07")),
            (2, Some("2020-01-08")),
            (3, Some("2020-01-09")),
            (4, Some("2020-01-10")),
        ],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list: Vec<Episode> = (1..=4)
        .map(|n| {
            ep(
                7100 + u64::from(n),
                1,
                n,
                Some(&format!("2020-01-0{}", n + 5)),
            )
        })
        .collect();
    for (e, got) in list.iter().zip(mapped(&tmdb, 4638, &list).await) {
        assert_eq!(got, Mapping::Unclear, "TVDB E{}", e.number);
    }
}

/// TMDB merged the two parts of the pilot, and the next episode aired the
/// day after: the parts cannot be told apart by position (three TVDB
/// episodes, two TMDB ones), so both are unclear rather than part 2 taking
/// the next day's episode.
#[tokio::test]
async fn merged_parts_next_to_a_daily_episode_are_unclear() {
    let server = MockServer::start().await;
    season(
        &server,
        4639,
        1,
        &[(1, Some("2021-03-01")), (2, Some("2021-03-02"))],
    )
    .await;
    let tmdb = tmdb_at(&server, Some("K"));
    let list = vec![
        ep(7201, 1, 1, Some("2021-03-01")),
        ep(7202, 1, 2, Some("2021-03-01")),
        ep(7203, 1, 3, Some("2021-03-02")),
    ];
    assert_eq!(
        mapped(&tmdb, 4639, &list).await,
        [Mapping::Unclear, Mapping::Unclear, Mapping::Unclear]
    );
}
