//! Source and filters of rows and folders (migration 38): list addresses,
//! filter checks, the stored JSON form and the sources of stored rows.

mod common;

use serde_json::{Value, json};
use tivio::catalog::CatalogRow;
use tivio::home_source::{
    FilterError, Filters, ListProvider, MaxRating, ReleaseStatus, Sort, Source, parse_list_url,
};

#[test]
fn list_addresses_of_the_three_providers() {
    let cases = [
        (
            "https://mdblist.com/lists/linaspurinis/top-watched-movies-of-the-week",
            ListProvider::Mdblist,
            "linaspurinis/top-watched-movies-of-the-week",
        ),
        ("mdblist.com/lists/u/x", ListProvider::Mdblist, "u/x"),
        (
            "https://www.mdblist.com/lists/u/x/",
            ListProvider::Mdblist,
            "u/x",
        ),
        (
            "http://MDBList.com/lists/u/x?sort=rank#top",
            ListProvider::Mdblist,
            "u/x",
        ),
        (
            "https://trakt.tv/users/u/lists/x",
            ListProvider::Trakt,
            "u/x",
        ),
        (
            "www.trakt.tv/users/garycrawfordgc/lists/latest-releases/?sort=rank,asc",
            ListProvider::Trakt,
            "garycrawfordgc/latest-releases",
        ),
        (
            "https://app.trakt.tv/users/u_1/lists/my.list",
            ListProvider::Trakt,
            "u_1/my.list",
        ),
        (
            "https://www.themoviedb.org/list/123",
            ListProvider::Tmdb,
            "123",
        ),
        (
            "themoviedb.org/list/8304403-best-of-2024/?language=de",
            ListProvider::Tmdb,
            "8304403",
        ),
        (
            "  https://themoviedb.org/list/123/  ",
            ListProvider::Tmdb,
            "123",
        ),
        ("themoviedb.org/list/000123", ListProvider::Tmdb, "123"),
        (
            "HTTPS://themoviedb.org/list/0042-x",
            ListProvider::Tmdb,
            "42",
        ),
        // A `://` in the query is no scheme.
        (
            "mdblist.com/lists/u/x?next=https://example.test/",
            ListProvider::Mdblist,
            "u/x",
        ),
        (
            "https://trakt.tv/users/u/lists/x?ref=http://example.test",
            ListProvider::Trakt,
            "u/x",
        ),
        (
            "mdblist.com/lists/u.v/x..y",
            ListProvider::Mdblist,
            "u.v/x..y",
        ),
    ];
    for (url, provider, id) in cases {
        assert_eq!(
            parse_list_url(url),
            Some((provider, id.to_owned())),
            "{url}"
        );
    }
}

#[test]
fn other_addresses_are_no_list() {
    for url in [
        "",
        "   ",
        "mdblist.com",
        "mdblist.com/lists/u",
        "mdblist.com/lists/u/x/items",
        "mdblist.com/lists//x",
        "mdblist.com/list/u/x",
        "evil.example/lists/u/x",
        "mdblist.com.evil.example/lists/u/x",
        "https://mdblist.com:8443/lists/u/x",
        "https://user@mdblist.com/lists/u/x",
        "ftp://mdblist.com/lists/u/x",
        "javascript://mdblist.com/lists/u/x",
        "trakt.tv/users/u/x",
        "trakt.tv/users/u/lists",
        "trakt.tv/users/u/watchlist",
        "trakt.tv/users/u%2F../lists/x",
        "themoviedb.org/list/",
        "themoviedb.org/list/abc",
        "themoviedb.org/list/0",
        "themoviedb.org/list/000",
        "themoviedb.org/list/-x",
        "themoviedb.org/list/12a",
        "mdblist.com/lists/.../x",
        "mdblist.com/lists/u/...",
        "trakt.tv/users/..../lists/x",
        "data://mdblist.com/lists/u/x",
        "file:///mdblist.com/lists/u/x",
        "themoviedb.org/movie/123",
        "themoviedb.org/list/1234567890123",
    ] {
        assert_eq!(parse_list_url(url), None, "{url:?}");
    }
}

#[test]
fn filters_are_checked() {
    assert_eq!(Filters::default().validate(), Ok(()));
    let full = Filters {
        release: ReleaseStatus::Released,
        min_rating: Some(6.5),
        min_votes: Some(200),
        year_from: Some(1990),
        year_to: Some(1999),
        language: Some("ko".to_owned()),
        genres_in: vec![28, 12],
        genres_out: vec![27],
        max_rating: Some(MaxRating::fsk(12)),
        sort: Sort::Rating,
        hide_without_poster: true,
        limit: Some(40),
    };
    assert_eq!(full.validate(), Ok(()));
    // One year alone, and the same year at both ends.
    for (from, to) in [
        (Some(2000), None),
        (None, Some(2000)),
        (Some(2000), Some(2000)),
    ] {
        let f = Filters {
            year_from: from,
            year_to: to,
            ..Filters::default()
        };
        assert_eq!(f.validate(), Ok(()), "{from:?}-{to:?}");
    }
    for fsk in [0, 6, 12, 16, 18] {
        let f = Filters {
            max_rating: Some(MaxRating::fsk(fsk)),
            ..Filters::default()
        };
        assert_eq!(f.validate(), Ok(()), "FSK {fsk}");
    }
    // Another country: any well-formed certification (its ladder is
    // checked where it is chosen).
    for (country, certification) in [("US", "PG-13"), ("FR", "Tous publics"), ("AT", "12")] {
        let f = Filters {
            max_rating: Some(MaxRating::new(country, certification)),
            ..Filters::default()
        };
        assert_eq!(f.validate(), Ok(()), "{country} {certification}");
    }

    let refused = |f: Filters| f.validate().unwrap_err();
    assert_eq!(
        refused(Filters {
            year_from: Some(2000),
            year_to: Some(1999),
            ..Filters::default()
        }),
        FilterError::YearOrder
    );
    for year in [0, 1869, 2101] {
        assert_eq!(
            refused(Filters {
                year_from: Some(year),
                ..Filters::default()
            }),
            FilterError::Year
        );
    }
    for fsk in [1, 7, 15, 17, 21] {
        assert_eq!(
            refused(Filters {
                max_rating: Some(MaxRating::fsk(fsk)),
                ..Filters::default()
            }),
            FilterError::Fsk,
            "FSK {fsk}"
        );
    }
    for (country, certification) in [
        ("DE", "PG-13"),
        ("DE", "012"),
        ("us", "R"),
        ("USA", "R"),
        ("US", ""),
        ("US", " R"),
    ] {
        assert_eq!(
            refused(Filters {
                max_rating: Some(MaxRating::new(country, certification)),
                ..Filters::default()
            }),
            FilterError::Fsk,
            "{country} {certification:?}"
        );
    }
    for rating in [-0.1, 10.1, f64::NAN, f64::INFINITY] {
        assert_eq!(
            refused(Filters {
                min_rating: Some(rating),
                ..Filters::default()
            }),
            FilterError::Rating
        );
    }
    for language in ["", "k", "KO", "kor", "k1"] {
        assert_eq!(
            refused(Filters {
                language: Some(language.to_owned()),
                ..Filters::default()
            }),
            FilterError::Language,
            "{language:?}"
        );
    }
    assert_eq!(
        refused(Filters {
            genres_in: vec![28, 27],
            genres_out: vec![27],
            ..Filters::default()
        }),
        FilterError::GenreBoth
    );
    for limit in [0, 501] {
        assert_eq!(
            refused(Filters {
                limit: Some(limit),
                ..Filters::default()
            }),
            FilterError::Limit
        );
    }
}

#[test]
fn filters_round_trip_and_none_is_empty_object() {
    assert_eq!(Filters::default().to_json(), json!({}));
    assert!(Filters::default().is_empty());
    let none: Filters = serde_json::from_value(json!({})).unwrap();
    assert_eq!(none, Filters::default());

    let full = Filters {
        release: ReleaseStatus::ReleasedOrCinema,
        min_rating: Some(7.0),
        min_votes: Some(1000),
        year_from: Some(1980),
        year_to: Some(1989),
        language: Some("de".to_owned()),
        genres_in: vec![35],
        genres_out: vec![16, 99],
        max_rating: Some(MaxRating::new("US", "PG-13")),
        sort: Sort::ReleaseDate,
        hide_without_poster: true,
        limit: Some(100),
    };
    let stored = full.to_json();
    assert_eq!(
        stored,
        json!({
            "release": "released_or_cinema",
            "min_rating": 7.0,
            "min_votes": 1000,
            "year_from": 1980,
            "year_to": 1989,
            "language": "de",
            "genres_in": [35],
            "genres_out": [16, 99],
            "max_rating": {"country": "US", "certification": "PG-13"},
            "sort": "release_date",
            "hide_without_poster": true,
            "limit": 100
        })
    );
    assert!(!full.is_empty());
    assert_eq!(serde_json::from_value::<Filters>(stored).unwrap(), full);

    for (status, name) in [
        (ReleaseStatus::Any, "any"),
        (ReleaseStatus::Released, "released"),
        (ReleaseStatus::ReleasedOrCinema, "released_or_cinema"),
        (ReleaseStatus::CinemaOnly, "cinema_only"),
    ] {
        assert_eq!(serde_json::to_value(status).unwrap(), json!(name));
    }
    for (sort, name) in [
        (Sort::Source, "source"),
        (Sort::Popularity, "popularity"),
        (Sort::Rating, "rating"),
        (Sort::ReleaseDate, "release_date"),
    ] {
        assert_eq!(serde_json::to_value(sort).unwrap(), json!(name));
    }
    // A value this version does not know is an error, not "no filter".
    assert!(serde_json::from_value::<Filters>(json!({"release": "soon"})).is_err());
    assert!(serde_json::from_value::<Filters>(json!({"max_fsk": "12"})).is_err());
    assert!(serde_json::from_value::<Filters>(json!({"max_rating": 12})).is_err());
    assert!(
        serde_json::from_value::<Filters>(
            json!({"max_rating": {"country": "DE", "certification": "12", "x": 1}})
        )
        .is_err()
    );
    // The former form is still read, as a German limit; both at once are
    // refused.
    assert_eq!(
        serde_json::from_value::<Filters>(json!({"max_fsk": 16, "min_votes": 5})).unwrap(),
        Filters {
            max_rating: Some(MaxRating::fsk(16)),
            min_votes: Some(5),
            ..Filters::default()
        }
    );
    assert!(
        serde_json::from_value::<Filters>(json!({
            "max_fsk": 16, "max_rating": {"country": "DE", "certification": "16"}
        }))
        .is_err()
    );
    // A misspelled key is an error too.
    assert!(serde_json::from_value::<Filters>(json!({"max_fks": 12})).is_err());
    assert!(serde_json::from_value::<Filters>(json!({"sort": "rating", "limt": 10})).is_err());

    // The rating is stored as written.
    let rating = Filters {
        min_rating: Some(7.1),
        ..Filters::default()
    };
    assert_eq!(rating.to_json(), json!({"min_rating": 7.1}));
    assert_eq!(rating.to_json().to_string(), r#"{"min_rating":7.1}"#);
}

#[test]
fn sources_round_trip() {
    let tmdb = Source::Tmdb {
        template: "year".to_owned(),
        params: json!({"year_from": 1990, "year_to": 1999}),
    };
    let stored = tmdb.to_json();
    assert_eq!(
        stored,
        json!({"type": "tmdb", "template": "year", "params": {"year_from": 1990, "year_to": 1999}})
    );
    assert_eq!(serde_json::from_value::<Source>(stored).unwrap(), tmdb);
    // Params left out: an empty object.
    assert_eq!(
        serde_json::from_value::<Source>(json!({"type": "tmdb", "template": "popular"})).unwrap(),
        Source::of_row("popular", &json!({}))
    );

    let list = Source::List {
        provider: ListProvider::Trakt,
        id: "u/x".to_owned(),
        url: "https://trakt.tv/users/u/lists/x".to_owned(),
        name: "Meine Liste".to_owned(),
    };
    let stored = list.to_json();
    assert_eq!(
        stored,
        json!({
            "type": "list",
            "provider": "trakt",
            "id": "u/x",
            "url": "https://trakt.tv/users/u/lists/x",
            "name": "Meine Liste"
        })
    );
    assert_eq!(serde_json::from_value::<Source>(stored).unwrap(), list);
    for (provider, name) in [
        (ListProvider::Mdblist, "mdblist"),
        (ListProvider::Trakt, "trakt"),
        (ListProvider::Tmdb, "tmdb"),
    ] {
        assert_eq!(serde_json::to_value(provider).unwrap(), json!(name));
        assert_eq!(provider.as_str(), name);
    }
    assert!(serde_json::from_value::<Source>(json!({"type": "addon", "url": "x"})).is_err());
    // Unknown keys and non-object params are refused.
    assert!(
        serde_json::from_value::<Source>(
            json!({"type": "tmdb", "template": "popular", "parms": {}})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<Source>(
            json!({"type": "list", "provider": "trakt", "id": "u/x", "url": "x", "nme": "X"})
        )
        .is_err()
    );
    for params in [json!([]), json!("x"), json!(1), Value::Null] {
        assert!(
            serde_json::from_value::<Source>(
                json!({"type": "tmdb", "template": "year", "params": params})
            )
            .is_err(),
            "{params}"
        );
    }
    assert!(
        serde_json::from_value::<Source>(
            json!({"type": "list", "provider": "imdb", "id": "x", "url": "x"})
        )
        .is_err()
    );
    assert_eq!(
        Source::of_folder(&json!({"keywords": [207317]})),
        Source::Tmdb {
            template: "discover".to_owned(),
            params: json!({"keywords": [207317]}),
        }
    );
}

fn row(source: Option<Value>, filters: Value) -> CatalogRow {
    CatalogRow {
        id: "r".to_owned(),
        kind: "movie".to_owned(),
        template: "language".to_owned(),
        params: json!({"language": "ko"}),
        name: "Koreanisch".to_owned(),
        position: 1,
        enabled: true,
        builtin: false,
        source,
        filters,
    }
}

#[test]
fn a_row_reads_its_source_and_filters() {
    let derived = Source::of_row("language", &json!({"language": "ko"}));
    // No stored source (written by an older service): from template and params.
    assert_eq!(row(None, json!({})).home_source().unwrap(), derived);
    // A stored TMDB source is only a copy: template and params win.
    let stale = json!({"type": "tmdb", "template": "popular", "params": {}});
    assert_eq!(row(Some(stale), json!({})).home_source().unwrap(), derived);
    let list = Source::List {
        provider: ListProvider::Mdblist,
        id: "u/x".to_owned(),
        url: "https://mdblist.com/lists/u/x".to_owned(),
        name: "X".to_owned(),
    };
    assert_eq!(
        row(Some(list.to_json()), json!({})).home_source().unwrap(),
        list
    );
    assert!(
        row(Some(json!({"type": "nonsense"})), json!({}))
            .home_source()
            .is_err()
    );

    assert_eq!(
        row(None, json!({})).home_filters().unwrap(),
        Filters::default()
    );
    assert_eq!(
        row(None, json!({"max_fsk": 12})).home_filters().unwrap(),
        Filters {
            max_rating: Some(MaxRating::fsk(12)),
            ..Filters::default()
        }
    );
    // Written back in the new form.
    assert_eq!(
        row(None, json!({"max_fsk": 12}))
            .home_filters()
            .unwrap()
            .to_json(),
        json!({"max_rating": {"country": "DE", "certification": "12"}})
    );
    assert!(row(None, json!({"max_fsk": "x"})).home_filters().is_err());
}

/// After migration 38 every builtin row has the source of its template and
/// params and no filters, so it reads exactly as before; a folder without a
/// stored source reads its rule.
#[tokio::test]
async fn stored_rows_and_folders_keep_their_source() {
    let Some(url) = common::db_url("stored_rows_and_folders_keep_their_source") else {
        return;
    };
    let pool = common::pool(&url).await;
    let rows = tivio::catalog::rows(&pool).await.unwrap();
    // The builtin rows (other tests add rows the old way, without source).
    let builtin: Vec<&CatalogRow> = rows.iter().filter(|r| r.builtin).collect();
    assert_eq!(builtin.len(), 10);
    for row in builtin {
        assert_eq!(
            row.source,
            Some(Source::of_row(&row.template, &row.params).to_json()),
            "{}",
            row.id
        );
        assert_eq!(row.filters, json!({}), "{}", row.id);
        assert!(row.home_filters().unwrap().is_empty());
    }

    // A folder's row written the old way (without source) reads its rule.
    let mut tx = pool.begin().await.unwrap();
    let collection: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collections (title) VALUES ('Startseite-Test') RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let folder_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tivio.central_collection_folders (collection_id, title)
         VALUES ($1, 'Filme') RETURNING id",
    )
    .bind(collection)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tivio.central_collection_rows (folder_id, title, kind, rule)
         VALUES ($1, 'Filme', 'movie', '{\"keywords\": [207317]}')",
    )
    .bind(folder_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    let folder: tivio::central_collections::Row = sqlx::query_as(
        "SELECT id, folder_id, title, kind, rule, include, exclude, position, source, filters
           FROM tivio.central_collection_rows WHERE folder_id = $1",
    )
    .bind(folder_id)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(folder.source, None);
    assert_eq!(
        folder.home_source().unwrap(),
        Source::of_folder(&json!({"keywords": [207317]}))
    );
    assert!(folder.home_filters().unwrap().is_empty());
    tx.rollback().await.unwrap();
}
