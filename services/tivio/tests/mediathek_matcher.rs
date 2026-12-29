//! Matching film list entries to movies and episodes (pure, no database).

use tivio::geo::GeoScope;
use tivio::mediathek::facts::{EpisodeFacts, MovieFacts};
use tivio::mediathek::filmliste::{Entry, Variant, read_filmliste};
use tivio::mediathek::index::MediathekIndex;
use tivio::mediathek::matcher::{match_episode, match_movie};
use tivio::mediathek::normalize::key;

const SAMPLE: &str = include_str!("fixtures/mediathek/filmliste-sample.json");

fn entries() -> Vec<Entry> {
    let mut v = Vec::new();
    read_filmliste(SAMPLE.as_bytes(), |e| v.push(e)).unwrap();
    v
}

fn sample_index() -> MediathekIndex {
    MediathekIndex::new(entries())
}

fn movie(titles: &[&str], year: Option<u16>, runtime_min: Option<u32>) -> MovieFacts {
    MovieFacts {
        titles: titles.iter().map(|t| t.to_string()).collect(),
        year,
        runtime_min,
    }
}

fn episode(series: &[&str], eps: &[&str], year: Option<u16>) -> EpisodeFacts {
    EpisodeFacts {
        series_titles: series.iter().map(|t| t.to_string()).collect(),
        episode_titles: eps.iter().map(|t| t.to_string()).collect(),
        years: year.into_iter().collect(),
    }
}

fn made(
    channel: &str,
    topic: &str,
    title: &str,
    year: Option<u16>,
    secs: u32,
    variant: Variant,
    url: &str,
) -> Entry {
    Entry {
        channel: channel.into(),
        topic: topic.into(),
        title: title.to_string(),
        key_title: key(title),
        key_topic: key(topic),
        key_episode: key(title),
        year,
        aired: None,
        duration_secs: secs,
        geo: GeoScope::Unrestricted,
        variant,
        url: url.to_string(),
        url_hd: None,
        url_low: None,
        subtitle: None,
    }
}

fn urls(v: &[Entry]) -> Vec<&str> {
    v.iter().map(|e| e.url.as_str()).collect()
}

#[test]
fn eight_mile_matches_the_3sat_entry() {
    let got = match_movie(
        &sample_index(),
        &movie(&["8 Mile"], Some(2002), Some(110)),
        true,
    );
    assert_eq!(got.len(), 1);
    assert_eq!(&*got[0].channel, "3Sat");
}

#[test]
fn tatort_variants_come_normal_first() {
    let mut all = entries();
    let normal = all
        .iter()
        .find(|e| e.key_title == "mord ist die beste medizin" && e.variant == Variant::Normal)
        .expect("Normal in der Fixture")
        .clone();
    let mut ad = normal.clone();
    ad.variant = Variant::AudioDescription;
    ad.url = "https://example.invalid/ad.mp4".into();
    all.push(ad);
    let got = match_movie(
        &MediathekIndex::new(all),
        &movie(&["Mord ist die beste Medizin"], Some(2014), Some(90)),
        true,
    );
    let variants: Vec<_> = got.iter().map(|e| e.variant).collect();
    assert_eq!(variants.len(), 3, "{variants:?}");
    assert_eq!(variants[0], Variant::Normal);
    assert!(variants.contains(&Variant::AudioDescription));
    assert!(variants.contains(&Variant::PlainLanguage));
}

#[test]
fn arte_film_matches_via_the_original_title() {
    let got = match_movie(
        &sample_index(),
        &movie(&["Europa liebt dich", "Europe, She Loves"], None, Some(100)),
        true,
    );
    assert_eq!(got.len(), 1);
    assert_eq!(&*got[0].channel, "ARTE.DE");
}

#[test]
fn remakes_with_the_same_title_yield_nothing() {
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Filme",
            "Der Film",
            Some(1960),
            5400,
            Variant::Normal,
            "u1",
        ),
        made(
            "ZDF",
            "Filme",
            "Der Film",
            Some(2020),
            5400,
            Variant::Normal,
            "u2",
        ),
    ]);
    let f = movie(&["Der Film"], None, Some(90));
    assert!(match_movie(&idx, &f, true).is_empty());

    // With a known year, only the fitting one is left.
    let f = movie(&["Der Film"], Some(2020), Some(90));
    assert_eq!(urls(&match_movie(&idx, &f, true)), ["u2"]);

    // Two years around the known one that disagree with each other.
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Filme",
            "Der Film",
            Some(2019),
            5400,
            Variant::Normal,
            "a",
        ),
        made(
            "ZDF",
            "Filme",
            "Der Film",
            Some(2021),
            5400,
            Variant::Normal,
            "b",
        ),
    ]);
    assert!(match_movie(&idx, &f, true).is_empty());
}

#[test]
fn same_film_at_two_channels_yields_both() {
    let idx = MediathekIndex::new([
        made(
            "3Sat",
            "Filme",
            "Der Film",
            Some(1952),
            5400,
            Variant::Normal,
            "u1",
        ),
        made(
            "ZDF",
            "Filme",
            "Der Film",
            Some(1952),
            5410,
            Variant::Normal,
            "u2",
        ),
    ]);
    let got = match_movie(&idx, &movie(&["Der Film"], Some(1952), Some(90)), false);
    assert_eq!(urls(&got), ["u1", "u2"]);
}

#[test]
fn entry_without_year_needs_a_unique_title() {
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Filme",
        "Der Film",
        None,
        5400,
        Variant::Normal,
        "u1",
    )]);
    let f = movie(&["Der Film"], Some(1952), Some(90));
    assert!(match_movie(&idx, &f, false).is_empty());
    assert_eq!(match_movie(&idx, &f, true).len(), 1);
}

#[test]
fn runtime_off_by_20_percent_or_missing_yields_nothing() {
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Filme",
        "Der Film",
        Some(2000),
        6480,
        Variant::Normal,
        "u1",
    )]);
    // 6480 s = 108 min against 90 min: 20 % too long.
    assert!(match_movie(&idx, &movie(&["Der Film"], Some(2000), Some(90)), true).is_empty());
    assert_eq!(
        match_movie(&idx, &movie(&["Der Film"], Some(2000), Some(100)), true).len(),
        1
    );
    assert!(match_movie(&idx, &movie(&["Der Film"], Some(2000), None), true).is_empty());
}

#[test]
fn year_off_by_two_is_rejected() {
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Filme",
        "Der Film",
        Some(2000),
        5400,
        Variant::Normal,
        "u1",
    )]);
    assert_eq!(
        match_movie(&idx, &movie(&["Der Film"], Some(2001), Some(90)), true).len(),
        1
    );
    assert!(match_movie(&idx, &movie(&["Der Film"], Some(2002), Some(90)), true).is_empty());
}

#[test]
fn episode_matches_and_lists_normal_first() {
    let idx = sample_index();
    let f = episode(&["Tatort"], &["Lucys Geburtstag"], None);
    let got = match_episode(&idx, &f);
    assert!(got.len() >= 3, "{:?}", urls(&got));
    assert_eq!(got[0].variant, Variant::Normal);
    assert!(got.iter().all(|e| e.key_episode == "lucys geburtstag"));
    let mut seen = urls(&got);
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), got.len(), "je URL nur einmal");
}

#[test]
fn episode_with_two_different_matching_titles_yields_nothing() {
    let f = episode(
        &["Tatort"],
        &["Lucys Geburtstag", "Das fleißige Lieschen"],
        None,
    );
    assert!(match_episode(&sample_index(), &f).is_empty());
}

#[test]
fn episode_names_in_two_languages_match_one_episode() {
    let f = episode(&["Tatort"], &["Lucy's Birthday", "Lucys Geburtstag"], None);
    assert!(!match_episode(&sample_index(), &f).is_empty());
}

#[test]
fn episode_year_is_a_cross_check_and_unknown_series_matches_nothing() {
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Serie",
            "Folge Eins",
            Some(2010),
            2700,
            Variant::Normal,
            "u1",
        ),
        made(
            "ZDF",
            "Serie",
            "Folge Eins",
            None,
            2700,
            Variant::Normal,
            "u2",
        ),
    ]);
    let f = episode(&["Serie"], &["Folge Eins"], Some(2020));
    assert_eq!(urls(&match_episode(&idx, &f)), ["u2"]);
    let f = episode(&["Andere"], &["Folge Eins"], None);
    assert!(match_episode(&idx, &f).is_empty());
}

#[test]
fn movie_without_year_only_matches_when_the_title_is_unique() {
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Filme",
        "Der Film",
        Some(1999),
        5400,
        Variant::Normal,
        "u1",
    )]);
    let f = movie(&["Der Film"], None, Some(90));
    assert!(match_movie(&idx, &f, false).is_empty());
    assert_eq!(urls(&match_movie(&idx, &f, true)), ["u1"]);
}

#[test]
fn tatort_episode_lists_exactly_its_cuts_normal_first() {
    let mut all = entries();
    // Expected: every fixture entry of the episode (Normal, AD, sign language,
    // and the ORF "Tatort: ..." title), plus the clone below.
    let mut ad2 = all
        .iter()
        .find(|e| e.key_episode == "lucys geburtstag" && e.variant == Variant::AudioDescription)
        .expect("AD in der Fixture")
        .clone();
    ad2.url = "https://example.invalid/ad2.mp4".into();
    all.push(ad2);
    let got = match_episode(
        &MediathekIndex::new(all.clone()),
        &episode(&["Tatort"], &["Lucys Geburtstag"], None),
    );
    let mut want: Vec<&Entry> = all
        .iter()
        .filter(|e| e.key_topic == "tatort" && e.key_episode == "lucys geburtstag")
        .collect();
    want.sort_by_key(|e| match e.variant {
        Variant::Normal => 0,
        Variant::AudioDescription => 1,
        Variant::PlainLanguage => 2,
        Variant::SignLanguage => 3,
        Variant::Original => 4,
    });
    let want_urls: Vec<&str> = want.iter().map(|e| e.url.as_str()).collect();
    assert_eq!(urls(&got), want_urls);
    let variants: Vec<_> = got.iter().map(|e| e.variant).collect();
    assert_eq!(variants[0], Variant::Normal);
    // ORF's own Normal entry and the 3sat/ZDF one, then the other cuts.
    assert_eq!(
        variants.iter().filter(|v| **v == Variant::Normal).count(),
        2
    );
    assert_eq!(variants[1], Variant::Normal);
    assert!(variants.contains(&Variant::AudioDescription));
    assert!(variants.contains(&Variant::SignLanguage));
    // Nothing of other episodes or the trailer sneaks in.
    assert!(got.iter().all(|e| e.key_episode == "lucys geburtstag"));
}

#[test]
fn dated_tatort_entry_matches_by_the_episodes_air_year() {
    let idx = sample_index();
    // "Diesmal ist es anders" is dated 2024 in the list; Tatort itself
    // started in 1970, which must not decide.
    let f = episode(&["Tatort"], &["Diesmal ist es anders"], Some(2024));
    assert_eq!(match_episode(&idx, &f).len(), 2);
    let f = episode(&["Tatort"], &["Diesmal ist es anders"], Some(1970));
    assert!(match_episode(&idx, &f).is_empty());
    let f = episode(&["Tatort"], &["Diesmal ist es anders"], Some(2018));
    assert!(match_episode(&idx, &f).is_empty());
    // TMDB and TVDB disagree: the entry must fit one of them.
    let mut f = episode(&["Tatort"], &["Diesmal ist es anders"], None);
    f.years = vec![2018, 2024];
    assert_eq!(match_episode(&idx, &f).len(), 2);
    f.years = vec![2018, 2010];
    assert!(match_episode(&idx, &f).is_empty());
}

#[test]
fn generic_episode_names_never_match() {
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Serie",
            "Folge 1",
            None,
            2700,
            Variant::Normal,
            "s1e1",
        ),
        made(
            "ZDF",
            "Serie",
            "Episode 3",
            None,
            2700,
            Variant::Normal,
            "e3",
        ),
        made("ZDF", "Serie", "Teil 2", None, 2700, Variant::Normal, "t2"),
        made("ZDF", "Serie", "4", None, 2700, Variant::Normal, "n4"),
        made(
            "ZDF",
            "Serie",
            "Der Anfang",
            None,
            2700,
            Variant::Normal,
            "anfang",
        ),
    ]);
    for name in ["Folge 1", "Folge1", "Episode 3", "Teil 2", "Part 2", "4"] {
        let f = episode(&["Serie"], &[name], None);
        assert!(match_episode(&idx, &f).is_empty(), "{name}");
    }
    // A generic name next to a real one: only the real one counts.
    let f = episode(&["Serie"], &["Der Anfang", "Episode 1"], None);
    assert_eq!(urls(&match_episode(&idx, &f)), ["anfang"]);
    let f = episode(&["Serie"], &["Der Anfang", "Folge 1"], None);
    assert_eq!(urls(&match_episode(&idx, &f)), ["anfang"]);
}

#[test]
fn series_episode_without_year_is_no_movie() {
    // "Alles kommt zurück" is a Tatort episode without a year in the list;
    // a TMDB movie of that title (unique there) must not take it.
    let f = movie(&["Alles kommt zurück"], Some(2023), Some(88));
    assert!(match_movie(&sample_index(), &f, true).is_empty());
    let f = movie(&["Alles kommt zurück"], None, Some(88));
    assert!(match_movie(&sample_index(), &f, true).is_empty());
    // A film topic, a topic named like the title, or a topic of this one
    // title only still match without a year.
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Filme",
            "Der Film",
            None,
            5400,
            Variant::Normal,
            "filme",
        ),
        made(
            "ARD",
            "Der Film",
            "Der Film",
            None,
            5400,
            Variant::Normal,
            "own",
        ),
        made(
            "ARTE.DE",
            "Kino",
            "Der Film",
            None,
            5400,
            Variant::Normal,
            "kino",
        ),
    ]);
    let got = match_movie(&idx, &movie(&["Der Film"], Some(2001), Some(90)), true);
    assert_eq!(urls(&got), ["filme", "own", "kino"]);
    // A topic with other titles that is no film topic: not without a year.
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Krimiserie",
            "Der Film",
            None,
            5400,
            Variant::Normal,
            "a",
        ),
        made(
            "ZDF",
            "Krimiserie",
            "Die Folge",
            None,
            5400,
            Variant::Normal,
            "b",
        ),
    ]);
    assert!(match_movie(&idx, &movie(&["Der Film"], Some(2001), Some(90)), true).is_empty());
    // Nor a dated one when TMDB has no year to compare.
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Krimiserie",
            "Der Film",
            Some(2001),
            5400,
            Variant::Normal,
            "a",
        ),
        made(
            "ZDF",
            "Krimiserie",
            "Die Folge",
            None,
            5400,
            Variant::Normal,
            "b",
        ),
    ]);
    assert!(match_movie(&idx, &movie(&["Der Film"], None, Some(90)), true).is_empty());
    // With both years the years decide, as before.
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Krimiserie",
            "Der Film",
            Some(2001),
            5400,
            Variant::Normal,
            "a",
        ),
        made(
            "ZDF",
            "Krimiserie",
            "Die Folge",
            None,
            5400,
            Variant::Normal,
            "b",
        ),
    ]);
    assert_eq!(
        urls(&match_movie(
            &idx,
            &movie(&["Der Film"], Some(2001), Some(90)),
            true
        )),
        ["a"]
    );
}
