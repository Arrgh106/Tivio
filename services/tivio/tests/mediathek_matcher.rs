//! Matching film list entries to movies and episodes (pure, no database).

use tivio::geo::GeoScope;
use tivio::mediathek::facts::{EpisodeFacts, MovieFacts};
use tivio::mediathek::filmliste::{Entry, Variant, read_filmliste};
use tivio::mediathek::index::MediathekIndex;
use tivio::mediathek::matcher::{match_episode, match_episode_explained, match_movie};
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
        ..Default::default()
    }
}

fn date(y: i16, m: i8, d: i8) -> jiff::civil::Date {
    jiff::civil::date(y, m, d)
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

// Relaxed matches: names and topics written differently, each needing a
// confirmation by runtime, numbers or broadcast date.

#[test]
fn tvdb_name_with_team_and_number_matches_by_runtime() {
    let mut f = episode(
        &["Tatort"],
        &["Eisner & Fellner - 63 - Dann sind wir Helden"],
        None,
    );
    f.runtime_min = vec![88];
    let got = match_episode(&sample_index(), &f);
    let mut seen = urls(&got);
    seen.sort();
    assert_eq!(
        seen,
        [
            "https://apasfiis.sf.apa.at/ipad/cms-austria/2026/12/27/tatort-dann-sind-wir-helden.mp4",
            "https://ard.example.akamaihd.net/tatort/dann-sind-wir-helden-ad.mp4",
            "https://ard.example.akamaihd.net/tatort/dann-sind-wir-helden.mp4",
        ]
    );
    assert_eq!(got[0].variant, Variant::Normal);
    assert_eq!(got[1].variant, Variant::Normal);
    assert_eq!(got[2].variant, Variant::AudioDescription);
}

#[test]
fn relaxed_match_without_confirmation_yields_nothing() {
    let f = episode(
        &["Tatort"],
        &["Eisner & Fellner - 63 - Dann sind wir Helden"],
        None,
    );
    assert!(match_episode(&sample_index(), &f).is_empty());
    // A runtime that does not fit confirms nothing either (88 vs 60 min).
    let mut f = f;
    f.runtime_min = vec![60];
    assert!(match_episode(&sample_index(), &f).is_empty());
}

#[test]
fn tvdb_name_matches_by_first_air_date() {
    let mut f = episode(
        &["Tatort"],
        &["Winkler & Schnabel - 19 - Siebenschläfer"],
        None,
    );
    f.first_aired = vec![date(2026, 12, 28)];
    let got = match_episode(&sample_index(), &f);
    assert_eq!(
        urls(&got),
        ["https://mdr.example.akamaihd.net/tatort/siebenschlaefer.mp4"]
    );
    // From 30 days before the first airing (pre-releases) to 14 days after.
    f.first_aired = vec![date(2026, 12, 14)];
    assert_eq!(match_episode(&sample_index(), &f).len(), 1);
    f.first_aired = vec![date(2026, 12, 13)];
    assert!(match_episode(&sample_index(), &f).is_empty());
    f.first_aired = vec![date(2027, 1, 27)];
    assert_eq!(match_episode(&sample_index(), &f).len(), 1);
    f.first_aired = vec![date(2027, 1, 28)];
    assert!(match_episode(&sample_index(), &f).is_empty());
}

/// The TVDB name of a Tatort as [`EpisodeFacts::unique_names`] has it when
/// no other episode of the series carries it.
fn unique(names: &[&str]) -> Vec<String> {
    names
        .iter()
        .flat_map(|n| tivio::mediathek::normalize::episode_name_candidates(n))
        .collect()
}

/// [`made`], broadcast on 20.12.2026.
fn rerun(
    channel: &str,
    topic: &str,
    title: &str,
    year: Option<u16>,
    secs: u32,
    variant: Variant,
    url: &str,
) -> Entry {
    let mut e = made(channel, topic, title, year, secs, variant, url);
    e.aired = Some(date(2026, 12, 20));
    e
}

#[test]
fn a_rerun_matches_by_runtime_when_its_name_is_unique_in_the_series() {
    // MDR repeats "Siebenschläfer" (first aired 12.10.2025) on 28.12.2026:
    // the title is the bare name, no year, no counter.
    let name = "Winkler & Schnabel - 19 - Siebenschläfer";
    let mut f = episode(&["Tatort"], &[name], Some(2025));
    f.first_aired = vec![date(2025, 10, 12)];
    f.numbers = vec![(2025, 24)];
    f.runtime_min = vec![90];
    // Without knowing the name is unique the runtime confirms nothing.
    f.list_aired_until = Some(date(2027, 1, 4));
    assert!(match_episode(&sample_index(), &f).is_empty());
    f.unique_names = unique(&[name]);
    // TVDB's list must reach the broadcast (28.12.2026), or it may not know a
    // new episode of that name yet.
    f.list_aired_until = Some(date(2026, 12, 1));
    assert!(match_episode(&sample_index(), &f).is_empty());
    f.list_aired_until = None;
    assert!(match_episode(&sample_index(), &f).is_empty());
    // An ended series gets no new episode of that name.
    f.series_ended = true;
    assert_eq!(match_episode(&sample_index(), &f).len(), 1);
    f.list_aired_until = Some(date(2026, 12, 1));
    assert_eq!(match_episode(&sample_index(), &f).len(), 1);
    f.series_ended = false;
    f.list_aired_until = Some(date(2026, 12, 28));
    assert_eq!(
        urls(&match_episode(&sample_index(), &f)),
        ["https://mdr.example.akamaihd.net/tatort/siebenschlaefer.mp4"]
    );
    // The runtime must still fit (15 %).
    f.runtime_min = vec![60];
    assert!(match_episode(&sample_index(), &f).is_empty());
}

#[test]
fn a_unique_name_needs_the_series_own_topic() {
    let name = "Team - 210 - X";
    let mut f = episode(&["Tatort"], &[name], Some(1990));
    f.runtime_min = vec![88];
    f.unique_names = unique(&[name]);
    f.list_aired_until = Some(date(2027, 1, 4));
    // A topic with a suffix, even with the series as the title's head.
    for (topic, title) in [
        ("Tatort aus Österreich", "Tatort: X"),
        ("Tatort Syrien", "X"),
    ] {
        let idx =
            MediathekIndex::new([rerun("ORF", topic, title, None, 5300, Variant::Normal, "u")]);
        assert!(match_episode(&idx, &f).is_empty(), "{topic}");
    }
    // The own topic, head or not.
    for title in ["X", "Tatort: X"] {
        let idx = MediathekIndex::new([rerun(
            "ARD",
            "Tatort",
            title,
            None,
            5300,
            Variant::Normal,
            "u",
        )]);
        assert_eq!(urls(&match_episode(&idx, &f)), ["u"], "{title}");
    }
}

#[test]
fn a_unique_name_needs_no_other_entry_of_that_name() {
    let name = "Team - 210 - X";
    let mut f = episode(&["Tatort"], &[name], Some(1990));
    f.runtime_min = vec![88];
    f.unique_names = unique(&[name]);
    f.list_aired_until = Some(date(2027, 1, 4));
    // Another entry under the series' topics shares the name but is not
    // confirmed: another programme, or the other part of a two-parter.
    for other in [
        rerun("ARD", "Tatort", "X", None, 1500, Variant::Normal, "other"),
        rerun(
            "ARD",
            "Tatort",
            "X",
            Some(2026),
            5300,
            Variant::Normal,
            "other",
        ),
        rerun(
            "ARD",
            "Tatort",
            "Tatort: X (2/2)",
            None,
            5300,
            Variant::Normal,
            "other",
        ),
        rerun(
            "ORF",
            "Tatort aus Österreich",
            "Tatort: X",
            None,
            5300,
            Variant::Normal,
            "other",
        ),
    ] {
        let idx = MediathekIndex::new([
            rerun("ARD", "Tatort", "X", None, 5300, Variant::Normal, "u"),
            other.clone(),
        ]);
        assert!(match_episode(&idx, &f).is_empty(), "{}", other.title);
    }
    // The same broadcast twice (another cut, another channel) is fine.
    let idx = MediathekIndex::new([
        rerun("ARD", "Tatort", "X", None, 5300, Variant::Normal, "u"),
        rerun(
            "MDR",
            "Tatort",
            "X (Audiodeskription)",
            None,
            5320,
            Variant::AudioDescription,
            "ad",
        ),
    ]);
    assert_eq!(urls(&match_episode(&idx, &f)), ["u", "ad"]);
}

#[test]
fn zdf_season_and_episode_in_the_title_confirm() {
    // Rosenheim-Cops S26E13, released before its TV airing.
    let mut e = made(
        "ZDF",
        "Die Rosenheim-Cops",
        "Das Rätsel um Frau Well (S26/E13)",
        None,
        2586,
        Variant::Normal,
        "zdf",
    );
    e.aired = Some(date(2026, 12, 22));
    let idx = MediathekIndex::new([e]);
    let mut f = episode(
        &["Die Rosenheim-Cops"],
        &["Das Rätsel um Frau Well"],
        Some(2027),
    );
    f.runtime_min = vec![45];
    f.numbers = vec![(26, 13)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["zdf"]);
    // Other numbers confirm nothing.
    f.numbers = vec![(26, 14)];
    assert!(match_episode(&idx, &f).is_empty());
    // The runtime veto still applies (2586 s is far from 90 minutes).
    f.numbers = vec![(26, 13)];
    f.runtime_min = vec![90];
    assert!(match_episode(&idx, &f).is_empty());
}

#[test]
fn a_promotional_title_suffix_does_not_hide_the_name() {
    // Rosenheim-Cops S26E01 as ZDF lists it, with its AD cut.
    let entry = |title: &str, variant, url: &str| {
        let mut e = made("ZDF", "Die Rosenheim-Cops", title, None, 2599, variant, url);
        e.aired = Some(date(2026, 9, 29));
        e
    };
    let idx = MediathekIndex::new([
        entry(
            "Tod im Tiny House - Neue Folgen (S26/E01) (Audiodeskription)",
            Variant::AudioDescription,
            "ad",
        ),
        entry(
            "Tod im Tiny House - Neue Folgen (S26/E01)",
            Variant::Normal,
            "zdf",
        ),
    ]);
    let mut f = episode(&["Die Rosenheim-Cops"], &["Tod im Tiny House"], Some(2026));
    f.runtime_min = vec![45];
    f.numbers = vec![(26, 1)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["zdf", "ad"]);
}

#[test]
fn a_pre_release_confirms_by_date_up_to_30_days_before_the_first_airing() {
    let mut e = made(
        "ZDF",
        "Die Rosenheim-Cops",
        "Das Rätsel um Frau Well (S26/E13)",
        None,
        2586,
        Variant::Normal,
        "zdf",
    );
    e.aired = Some(date(2026, 12, 22));
    let idx = MediathekIndex::new([e]);
    let mut f = episode(
        &["Die Rosenheim-Cops"],
        &["Das Rätsel um Frau Well"],
        Some(2027),
    );
    f.runtime_min = vec![45];
    f.first_aired = vec![date(2027, 1, 5)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["zdf"]);
    f.first_aired = vec![date(2027, 1, 21)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["zdf"]);
    f.first_aired = vec![date(2027, 1, 22)];
    assert!(match_episode(&idx, &f).is_empty());
}

#[test]
fn rosenheim_cops_match_by_season_and_counter() {
    let mut f = episode(&["Die Rosenheim-Cops"], &["Abwärts in den Tod"], None);
    f.numbers = vec![(4, 24)];
    let got = match_episode(&sample_index(), &f);
    assert_eq!(
        urls(&got),
        ["https://apasfiis.sf.apa.at/cms-austria/2026/12/29/rosenheim-cops-24.mp4/playlist.m3u8"]
    );
    // Other numbers confirm nothing.
    f.numbers = vec![(4, 23)];
    assert!(match_episode(&sample_index(), &f).is_empty());
}

#[test]
fn topic_with_suffix_of_another_programme_never_matches() {
    // "Tatort Syrien" is a 44-minute documentary series.
    let mut f = episode(&["Tatort"], &["Team - 1 - Die Spur der Folter"], None);
    f.runtime_min = vec![88];
    assert!(match_episode(&sample_index(), &f).is_empty());
    let mut f = episode(&["Tatort"], &["Die Spur der Folter"], None);
    f.runtime_min = vec![88];
    assert!(match_episode(&sample_index(), &f).is_empty());
}

#[test]
fn two_episodes_with_the_same_core_name_yield_nothing() {
    let idx = MediathekIndex::new([
        made(
            "ZDF",
            "Serie",
            "Der Fall (3/8)",
            None,
            2700,
            Variant::Normal,
            "a",
        ),
        made(
            "ZDF",
            "Serie",
            "Der Fall (5/8)",
            None,
            2700,
            Variant::Normal,
            "b",
        ),
    ]);
    let mut f = episode(&["Serie"], &["Team - 1 - Der Fall"], None);
    f.runtime_min = vec![45];
    assert!(match_episode(&idx, &f).is_empty());
    // Names in two languages that lead to different entries: ambiguous too.
    let idx = MediathekIndex::new([
        made("ZDF", "Serie", "Helden", None, 2700, Variant::Normal, "de"),
        made("ZDF", "Serie", "Heroes", None, 2700, Variant::Normal, "en"),
    ]);
    let mut f = episode(&["Serie"], &["A - 1 - Helden", "A - 1 - Heroes"], None);
    f.runtime_min = vec![45];
    assert!(match_episode(&idx, &f).is_empty());
}

#[test]
fn two_parters_never_mix_up_their_parts() {
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Serie",
        "Der Fall (2/2)",
        None,
        5400,
        Variant::Normal,
        "teil2",
    )]);
    // Both sides count, and the parts differ.
    let mut f = episode(&["Serie"], &["Der Fall (1/2)"], None);
    f.runtime_min = vec![90];
    assert!(match_episode(&idx, &f).is_empty());
    // The entry is a part, the name is none: only numbers may confirm.
    let mut f = episode(&["Serie"], &["Der Fall"], None);
    f.runtime_min = vec![90];
    f.first_aired = vec![date(2026, 1, 1)];
    assert!(match_episode(&idx, &f).is_empty());
    // The same part on both sides still matches.
    let mut f = episode(&["Serie"], &["Team - 2 - Der Fall (2/2)"], None);
    f.runtime_min = vec![90];
    assert_eq!(urls(&match_episode(&idx, &f)), ["teil2"]);
    // With matching numbers a part matches a name without counter.
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Serie Staffel 3",
        "Der Fall (2/2)",
        None,
        5400,
        Variant::Normal,
        "teil2",
    )]);
    let mut f = episode(&["Serie"], &["Der Fall"], None);
    f.numbers = vec![(3, 2)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["teil2"]);
}

#[test]
fn relaxed_match_keeps_the_year_check() {
    let idx = MediathekIndex::new([made(
        "ZDF",
        "Serie",
        "Der Fall",
        Some(2010),
        2700,
        Variant::Normal,
        "a",
    )]);
    let mut f = episode(&["Serie"], &["Team - 1 - Der Fall"], Some(2020));
    f.runtime_min = vec![45];
    assert!(match_episode(&idx, &f).is_empty());
    f.years = vec![2010];
    assert_eq!(urls(&match_episode(&idx, &f)), ["a"]);
}

#[test]
fn runtime_alone_does_not_confirm_when_only_the_episode_has_a_year() {
    // A Tatort of 1990 against a new one of the same name without a year:
    // every Tatort runs about 88 minutes.
    let mut e = made("ARD", "Tatort", "X", None, 5300, Variant::Normal, "new");
    e.aired = Some(date(2026, 12, 20));
    let idx = MediathekIndex::new([e]);
    let mut f = episode(&["Tatort"], &["Team - 210 - X"], Some(1990));
    f.runtime_min = vec![88];
    f.first_aired = vec![date(1990, 3, 4)];
    assert!(match_episode(&idx, &f).is_empty());
    // A name TVDB's list does not show as unique confirms nothing either
    // (two episodes named "X": `unique_names` lacks it).
    f.unique_names = vec!["team 210 x".into()];
    assert!(match_episode(&idx, &f).is_empty());
    // A name no other episode of the series carries: the entry is a rerun,
    // once TVDB's list reaches its broadcast.
    f.unique_names = vec!["team 210 x".into(), "x".into()];
    assert!(match_episode(&idx, &f).is_empty());
    f.list_aired_until = Some(date(2026, 12, 19));
    assert!(match_episode(&idx, &f).is_empty());
    f.list_aired_until = Some(date(2026, 12, 20));
    assert_eq!(urls(&match_episode(&idx, &f)), ["new"]);
    f.unique_names.clear();
    // Without a year on either side the runtime confirms.
    f.years.clear();
    f.first_aired.clear();
    assert_eq!(urls(&match_episode(&idx, &f)), ["new"]);
}

#[test]
fn runtime_alone_does_not_confirm_a_topic_suffix_without_the_series_head() {
    let mut e = made(
        "ZDF",
        "Tatort Syrien",
        "X",
        None,
        5300,
        Variant::Normal,
        "doc",
    );
    e.aired = Some(date(2026, 12, 20));
    let idx = MediathekIndex::new([e]);
    let mut f = episode(&["Tatort"], &["Team - 1 - X"], None);
    f.runtime_min = vec![88];
    assert!(match_episode(&idx, &f).is_empty());
    // A date still confirms (5300 s is within 35 % of 88 minutes).
    f.first_aired = vec![date(2026, 12, 20)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["doc"]);
}

#[test]
fn a_contradicting_runtime_vetoes_a_date_confirmation() {
    // A 30 minute documentary aired right after a new Tatort of the same name.
    let mut e = made(
        "ZDF",
        "Tatort Syrien",
        "X",
        None,
        1800,
        Variant::Normal,
        "doc",
    );
    e.aired = Some(date(2026, 12, 20));
    let idx = MediathekIndex::new([e]);
    let mut f = episode(&["Tatort"], &["Team - 1 - X"], None);
    f.first_aired = vec![date(2026, 12, 20)];
    f.runtime_min = vec![88];
    assert!(match_episode(&idx, &f).is_empty());
    // One known runtime that fits lifts the veto.
    f.runtime_min = vec![88, 30];
    assert_eq!(urls(&match_episode(&idx, &f)), ["doc"]);
    // Without any known runtime the date confirms as before.
    f.runtime_min.clear();
    assert_eq!(urls(&match_episode(&idx, &f)), ["doc"]);
}

#[test]
fn the_runtime_veto_is_35_percent_and_covers_numbers() {
    // 100 minutes: 65 to 135 minutes pass.
    let mut f = episode(&["Die Rosenheim-Cops"], &["Mord"], None);
    f.numbers = vec![(1, 2)];
    f.runtime_min = vec![100];
    let hit = |secs| {
        let e = made(
            "ZDF",
            "Die Rosenheim-Cops Staffel 1",
            "Die Rosenheim-Cops (2/25): Mord",
            None,
            secs,
            Variant::Normal,
            "u",
        );
        !match_episode(&MediathekIndex::new([e]), &f).is_empty()
    };
    assert!(hit(3900));
    assert!(hit(8100));
    assert!(!hit(3899));
    assert!(!hit(8101));
}

#[test]
fn the_runtime_veto_leaves_strict_matches_alone() {
    let idx = MediathekIndex::new([made(
        "ARD",
        "Tatort",
        "X",
        None,
        1800,
        Variant::Normal,
        "strict",
    )]);
    let mut f = episode(&["Tatort"], &["X"], None);
    f.runtime_min = vec![88];
    assert_eq!(urls(&match_episode(&idx, &f)), ["strict"]);
}

#[test]
fn strict_and_relaxed_hits_come_together_normal_first() {
    // ARD lists "Dann sind wir Helden" under "Tatort" (strict); ORF lists
    // "Tatort: Dann sind wir Helden" under "Tatort aus Österreich" (relaxed,
    // the head names the series, the runtime confirms).
    let mut f = episode(&["Tatort"], &["Dann sind wir Helden"], None);
    f.runtime_min = vec![88];
    let got = match_episode(&sample_index(), &f);
    let mut seen = urls(&got);
    seen.sort();
    assert_eq!(
        seen,
        [
            "https://apasfiis.sf.apa.at/ipad/cms-austria/2026/12/27/tatort-dann-sind-wir-helden.mp4",
            "https://ard.example.akamaihd.net/tatort/dann-sind-wir-helden-ad.mp4",
            "https://ard.example.akamaihd.net/tatort/dann-sind-wir-helden.mp4",
        ]
    );
    let variants: Vec<_> = got.iter().map(|e| e.variant).collect();
    assert_eq!(
        variants,
        [Variant::Normal, Variant::Normal, Variant::AudioDescription]
    );
    // Without confirmation only the strict ARD entries are left.
    let f = episode(&["Tatort"], &["Dann sind wir Helden"], None);
    let got = match_episode(&sample_index(), &f);
    assert!(got.iter().all(|e| &*e.channel == "ARD"), "{:?}", urls(&got));
    assert_eq!(got.len(), 2);
}

#[test]
fn an_empty_episode_match_names_its_reason() {
    let idx = sample_index();
    let reason = |f: &EpisodeFacts| {
        let (found, reason) = match_episode_explained(&idx, f);
        assert_eq!(found.is_empty(), reason.is_some(), "{reason:?}");
        assert_eq!(urls(&found), urls(&match_episode(&idx, f)));
        reason
    };
    let lucy = "Lucys Geburtstag";
    assert_eq!(reason(&episode(&["Tatort"], &[lucy], None)), None);
    assert_eq!(
        reason(&episode(&["Tatort"], &[], None)),
        Some("keine Daten")
    );
    assert_eq!(reason(&episode(&[], &[lucy], None)), Some("keine Daten"));
    assert_eq!(
        reason(&episode(&["Gibt es nicht"], &[lucy], None)),
        Some("kein Thema")
    );
    assert_eq!(
        reason(&episode(&["Tatort"], &["Diesen Namen gibt es nicht"], None)),
        Some("kein Name passt")
    );
    // Only a core name in common, nothing to confirm it.
    assert_eq!(
        reason(&episode(
            &["Tatort"],
            &["Eisner & Fellner - 63 - Dann sind wir Helden"],
            None
        )),
        Some("ohne Bestätigung")
    );
    // Two episodes' names.
    assert_eq!(
        reason(&episode(
            &["Tatort"],
            &[lucy, "Mord ist die beste Medizin"],
            None
        )),
        Some("mehrdeutig")
    );
}

#[test]
fn a_rejected_year_counts_as_unconfirmed() {
    let idx = MediathekIndex::new([made(
        "ARD",
        "Tatort",
        "Der Fall",
        Some(2024),
        5400,
        Variant::Normal,
        "https://example.invalid/fall.mp4",
    )]);
    let (found, reason) =
        match_episode_explained(&idx, &episode(&["Tatort"], &["Der Fall"], Some(1990)));
    assert!(found.is_empty());
    assert_eq!(reason, Some("ohne Bestätigung"));
}

#[test]
fn title_numbers_need_the_series_own_topic_or_a_season_topic() {
    // Tatort Syrien counts its documentaries by year (S2025/E02), like TVDB
    // counts Tatort.
    let mut f = episode(&["Tatort"], &["Team - 1 - Trauma"], None);
    f.numbers = vec![(2025, 2)];
    for (topic, title) in [
        ("Tatort Syrien", "Trauma (S2025/E02)"),
        ("Tatort Israel", "Trauma (S2025/E02)"),
    ] {
        let idx = MediathekIndex::new([made(
            "ZDF",
            topic,
            title,
            None,
            2700,
            Variant::Normal,
            "doc",
        )]);
        assert!(match_episode(&idx, &f).is_empty(), "{topic}");
    }
    // Under the own topic, with the series as head, or under a season topic.
    for (topic, title) in [
        ("Tatort", "Trauma (S2025/E02)"),
        ("Tatort Syrien", "Tatort: Trauma (S2025/E02)"),
        ("Tatort Staffel 2025", "Trauma (S2025/E02)"),
    ] {
        let idx =
            MediathekIndex::new([made("ARD", topic, title, None, 5300, Variant::Normal, "u")]);
        assert_eq!(urls(&match_episode(&idx, &f)), ["u"], "{topic}");
    }
}

#[test]
fn a_release_before_the_first_airing_needs_the_series_own_topic() {
    // No runtime known before the premiere: no veto.
    let mut f = episode(&["Tatort"], &["Team - 1 - X"], None);
    f.first_aired = vec![date(2026, 12, 28)];
    let idx = MediathekIndex::new([rerun(
        "ZDF",
        "Tatort Doku",
        "X",
        None,
        1800,
        Variant::Normal,
        "doc",
    )]);
    assert!(match_episode(&idx, &f).is_empty());
    // After the first airing the date still confirms under a suffix topic.
    f.first_aired = vec![date(2026, 12, 15)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["doc"]);
    // Before it, under the own topic.
    f.first_aired = vec![date(2026, 12, 28)];
    let idx = MediathekIndex::new([rerun(
        "ARD",
        "Tatort",
        "X",
        None,
        5300,
        Variant::Normal,
        "u",
    )]);
    assert_eq!(urls(&match_episode(&idx, &f)), ["u"]);
}

#[test]
fn a_name_another_episode_carries_is_confirmed_by_numbers_only() {
    // An old Tatort "X" repeated on 20.12. and a new one premiering 28.12.
    let idx = MediathekIndex::new([rerun(
        "ARD",
        "Tatort",
        "X",
        None,
        5300,
        Variant::Normal,
        "old",
    )]);
    let mut f = episode(&["Tatort"], &["Team - 1 - X"], None);
    f.runtime_min = vec![88];
    f.ambiguous_names = vec!["x".into()];
    // Not by runtime (no year on either side),
    assert!(match_episode(&idx, &f).is_empty());
    // nor by a date before the premiere,
    f.first_aired = vec![date(2026, 12, 28)];
    assert!(match_episode(&idx, &f).is_empty());
    // nor after it.
    f.first_aired = vec![date(2026, 12, 15)];
    assert!(match_episode(&idx, &f).is_empty());
    // Without TVDB's word the date confirms.
    f.ambiguous_names.clear();
    assert_eq!(urls(&match_episode(&idx, &f)), ["old"]);
    // Numbers do confirm.
    let idx = MediathekIndex::new([rerun(
        "ARD",
        "Tatort",
        "X (S2026/E40)",
        None,
        5300,
        Variant::Normal,
        "new",
    )]);
    f.ambiguous_names = vec!["x".into()];
    f.numbers = vec![(2026, 40)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["new"]);
}

#[test]
fn a_strict_match_on_a_name_another_episode_carries_needs_numbers() {
    // TVDB lists two Tatort "X" (1990 and 2026); the entry is the old one's
    // rerun, or the new one: its name alone cannot tell.
    let idx = MediathekIndex::new([rerun(
        "ARD",
        "Tatort",
        "X",
        None,
        5300,
        Variant::Normal,
        "x",
    )]);
    let mut f = episode(&["Tatort"], &["X"], None);
    // Without TVDB's word: strict as ever.
    assert_eq!(urls(&match_episode(&idx, &f)), ["x"]);
    f.ambiguous_names = vec!["x".into()];
    assert!(match_episode(&idx, &f).is_empty());
    // Numbers in the title under the own topic confirm it.
    let mut e = rerun(
        "ARD",
        "Tatort",
        "X (S2026/E05)",
        None,
        5300,
        Variant::Normal,
        "new",
    );
    e.key_episode = key("X");
    let idx = MediathekIndex::new([e]);
    f.numbers = vec![(2026, 5)];
    assert_eq!(urls(&match_episode(&idx, &f)), ["new"]);
    f.numbers = vec![(1990, 3)];
    assert!(match_episode(&idx, &f).is_empty());
}
