//! Reading and filtering the MediathekView film list (no database needed).

use std::io::{Read, Write};

use tivio::geo::GeoScope;
use tivio::mediathek::filmliste::{
    Entry, Variant, is_candidate, read_filmliste, variant_of, year_of,
};
use tivio::mediathek::{normalize, open_xz};

const SAMPLE: &str = include_str!("fixtures/mediathek/filmliste-sample.json");

fn read_sample() -> (Vec<Entry>, String) {
    let mut entries = Vec::new();
    let meta = read_filmliste(SAMPLE.as_bytes(), |e| entries.push(e)).expect("Fixture lesbar");
    (entries, meta.created)
}

fn find<'a>(entries: &'a [Entry], title: &str) -> &'a Entry {
    entries
        .iter()
        .find(|e| e.title == title)
        .unwrap_or_else(|| panic!("Eintrag {title:?} fehlt"))
}

#[test]
fn counts_candidates_and_reads_the_header() {
    let (entries, created) = read_sample();
    // 44 sample rows; 7 are not candidates (two Hörfassung, two tagesschau,
    // DW, a short trailer, "Trailer Park").
    assert_eq!(entries.len(), 37);
    assert_eq!(created, "13.12.2026, 21:11");
}

#[test]
fn eight_mile_is_parsed_completely() {
    let (entries, _) = read_sample();
    let e = find(&entries, "8 Mile - Spielfilm, USA 2002");
    assert_eq!(&*e.channel, "3Sat");
    assert_eq!(&*e.topic, "Spielfilm");
    assert_eq!(e.year, Some(2002));
    assert_eq!(e.duration_secs, 6353);
    assert_eq!(
        e.geo,
        GeoScope::Only(vec!["DE".into(), "AT".into(), "CH".into()])
    );
    assert_eq!(e.variant, Variant::Normal);
    assert_eq!(e.key_title, "8 mile");
    assert_eq!(e.key_topic, "spielfilm");
    assert!(e.url.starts_with("https://"));
    // "98|<rest>" resolves to the first 98 characters of `url` plus the rest.
    let hd = e.url_hd.as_deref().expect("HD-Adresse");
    assert!(hd.starts_with("https://"), "HD nicht aufgelöst: {hd}");
    assert_eq!(&hd[..98], &e.url[..98]);
    assert!(hd.ends_with("6660k_p37v17.mp4"));
    assert!(!hd.contains('|'));
    let low = e.url_low.as_deref().expect("Adresse klein");
    assert!(low.starts_with("https://") && !low.contains('|'));
}

#[test]
fn tatort_variants_share_the_episode_key() {
    let (entries, _) = read_sample();
    let ad = find(&entries, "Alles kommt zurück (Audiodeskription)");
    let normal = find(&entries, "Alles kommt zurück");
    assert_eq!(ad.variant, Variant::AudioDescription);
    assert_eq!(normal.variant, Variant::Normal);
    assert_eq!(ad.key_episode, normal.key_episode);
    assert_eq!(ad.key_title, normal.key_title);

    let plain = find(
        &entries,
        "Mord ist die beste Medizin (2014) (klare Sprache)",
    );
    let plain_normal = find(&entries, "Mord ist die beste Medizin (2014)");
    assert_eq!(plain.variant, Variant::PlainLanguage);
    assert_eq!(plain.key_episode, plain_normal.key_episode);
    assert_eq!(plain.year, Some(2014));

    let dgs = find(&entries, "Lucys Geburtstag (Gebärdensprache)");
    assert_eq!(dgs.variant, Variant::SignLanguage);
    // The ORF version carries a "Tatort: " prefix in the title.
    let orf = find(&entries, "Tatort: Lucys Geburtstag");
    assert_eq!(orf.key_episode, dgs.key_episode);
}

#[test]
fn combined_markers_are_audio_description() {
    let (entries, _) = read_sample();
    let both = find(
        &entries,
        "Tatort: Diesmal ist es anders (klare Sprache) (Audiodeskription)",
    );
    let plain = find(&entries, "Tatort: Diesmal ist es anders (klare Sprache)");
    assert_eq!(both.variant, Variant::AudioDescription);
    assert_eq!(plain.variant, Variant::PlainLanguage);
    assert_eq!(both.key_episode, plain.key_episode);
    assert_eq!(
        variant_of("Film (Audiodeskription) (klare Sprache)"),
        (Variant::AudioDescription, "Film".into())
    );
    assert_eq!(
        variant_of("Film (OV) (DGS)"),
        (Variant::SignLanguage, "Film".into())
    );
}

#[test]
fn news_and_trailers_are_dropped() {
    let (entries, _) = read_sample();
    assert!(entries.iter().all(|e| !e.title.contains("tagesschau")));
    assert!(entries.iter().all(|e| !e.title.contains("Trailer")));
    assert!(entries.iter().all(|e| !e.title.contains("Hörfassung")));
    assert!(entries.iter().all(|e| &*e.channel != "DW"));
}

#[test]
fn empty_channel_and_topic_are_inherited() {
    let (entries, _) = read_sample();
    // In the file the second row has neither sender nor topic.
    let normal = find(&entries, "Alles kommt zurück");
    assert_eq!(&*normal.channel, "NDR");
    assert_eq!(&*normal.topic, "Tatort");
    // Inherited values share one allocation.
    let ad = find(&entries, "Alles kommt zurück (Audiodeskription)");
    assert!(std::sync::Arc::ptr_eq(&ad.channel, &normal.channel));
    assert!(std::sync::Arc::ptr_eq(&ad.topic, &normal.topic));
}

#[test]
fn srf_without_geo_field_is_swiss_only() {
    let (entries, _) = read_sample();
    let e = find(&entries, "Wie überlebt die Clubkultur die Coronakrise?");
    assert_eq!(&*e.channel, "SRF");
    assert_eq!(e.geo, GeoScope::Only(vec!["CH".into()]));
}

#[test]
fn geo_parse() {
    assert_eq!(GeoScope::parse("", "ZDF"), GeoScope::Unrestricted);
    assert_eq!(
        GeoScope::parse("DE", "ARD"),
        GeoScope::Only(vec!["DE".into()])
    );
    assert_eq!(
        GeoScope::parse("DE-AT-CH-EU", "ARTE.DE"),
        GeoScope::Only(vec!["DE".into(), "AT".into(), "CH".into(), "EU".into()])
    );
    assert_eq!(
        GeoScope::parse("", "SRF"),
        GeoScope::Only(vec!["CH".into()])
    );
    // A field set for SRF wins over the default.
    assert_eq!(
        GeoScope::parse("DE", "SRF"),
        GeoScope::Only(vec!["DE".into()])
    );
}

#[test]
fn candidate_rules() {
    assert!(is_candidate("ZDF", "Filme", "Heidi", 6382));
    assert!(is_candidate("ARTE.FR", "Filme", "Heidi", 18 * 60));
    assert!(
        !is_candidate("ZDF", "Filme", "Heidi", 18 * 60 - 1),
        "zu kurz"
    );
    assert!(
        !is_candidate("DW", "Der Tag", "Der Tag", 3000),
        "Sender nicht gelistet"
    );
    assert!(!is_candidate("tagesschau24", "Filme", "Heidi", 3000));
    assert!(!is_candidate(
        "ARD",
        "tagesschau",
        "tagesschau 20:00 Uhr",
        3000
    ));
    assert!(!is_candidate("ZDF", "heute journal", "Folge", 3000));
    assert!(
        !is_candidate("ZDF", "Heute-Journal", "Folge", 3000),
        "Themen normalisiert"
    );
    assert!(!is_candidate(
        "ZDF",
        "Theater und Tanz",
        "Trailer Park",
        3300
    ));
    assert!(!is_candidate("ZDF", "Filme", "Heidi - Teaser", 3300));
    assert!(!is_candidate(
        "ARD",
        "Maus",
        "Frankreich-Maus - Hörfassung",
        3000
    ));
}

#[test]
fn variants() {
    assert_eq!(
        variant_of("Film (Audiodeskription)"),
        (Variant::AudioDescription, "Film".into())
    );
    assert_eq!(
        variant_of("Film (klare Sprache)"),
        (Variant::PlainLanguage, "Film".into())
    );
    assert_eq!(
        variant_of("Film (mit Gebärdensprache)"),
        (Variant::SignLanguage, "Film".into())
    );
    assert_eq!(
        variant_of("Film (DGS)"),
        (Variant::SignLanguage, "Film".into())
    );
    assert_eq!(variant_of("Film (OV)"), (Variant::Original, "Film".into()));
    assert_eq!(
        variant_of("Film (Originalversion)"),
        (Variant::Original, "Film".into())
    );
    assert_eq!(variant_of("Film (OmU)"), (Variant::Original, "Film".into()));
    assert_eq!(
        variant_of("Film - Audiodeskription"),
        (Variant::AudioDescription, "Film".into())
    );
    assert_eq!(
        variant_of("Heilung (2026) (Audiodeskription)"),
        (Variant::AudioDescription, "Heilung (2026)".into())
    );
    assert_eq!(
        variant_of("Film (mit Untertitel)"),
        (Variant::Normal, "Film (mit Untertitel)".into())
    );
    assert_eq!(variant_of("Film"), (Variant::Normal, "Film".into()));
}

#[test]
fn normalisation() {
    assert_eq!(normalize::key("Amélie"), normalize::key("Amelie"));
    assert_eq!(normalize::key("Straße"), normalize::key("Strasse"));
    assert_eq!(
        normalize::key("M – Eine Stadt sucht einen Mörder"),
        normalize::key("M - Eine Stadt sucht einen Morder")
    );
    assert_eq!(normalize::key("Mörder"), "morder");
    assert_eq!(
        normalize::key("  Der   Pate: Teil II!  "),
        "der pate teil ii"
    );
    // Articles stay.
    assert_eq!(normalize::key("Die Päpstin"), "die papstin");
}

#[test]
fn suffix_stripping() {
    assert_eq!(
        normalize::strip_suffixes("8 Mile - Spielfilm, USA 2002"),
        "8 Mile"
    );
    assert_eq!(
        normalize::strip_suffixes(
            "Die Päpstin - Spielfilm, Deutschland/Spanien/Italien/Großbritannien 2009"
        ),
        "Die Päpstin"
    );
    assert_eq!(
        normalize::strip_suffixes("Mord ist die beste Medizin (2014)"),
        "Mord ist die beste Medizin"
    );
    assert_eq!(
        normalize::strip_suffixes("Heilung (2026) (Audiodeskription)"),
        "Heilung"
    );
    assert_eq!(
        normalize::strip_suffixes("Das fleißige Lieschen - Audiodeskription"),
        "Das fleißige Lieschen"
    );
    assert_eq!(
        normalize::strip_suffixes("Alles kommt zurück"),
        "Alles kommt zurück"
    );
    // A dash inside the title is not a suffix.
    assert_eq!(
        normalize::strip_suffixes("M - Eine Stadt sucht einen Mörder"),
        "M - Eine Stadt sucht einen Mörder"
    );
}

#[test]
fn years() {
    assert_eq!(year_of("8 Mile - Spielfilm, USA 2002", ""), Some(2002));
    assert_eq!(year_of("Mord ist die beste Medizin (2014)", ""), Some(2014));
    assert_eq!(year_of("Heilung (2026) (Audiodeskription)", ""), Some(2026));
    assert_eq!(
        year_of(
            "Mord ist die beste Medizin",
            "Fernsehfilm Deutschland 2014 +++ Es sollte"
        ),
        Some(2014)
    );
    assert_eq!(
        year_of("Schachnovelle", "Spielfilm, Österreich 2013 Wien, 1938."),
        Some(2013)
    );
    assert_eq!(
        year_of(
            "Schachnovelle",
            "Spielfilm Deutschland 2021 Österreich, 1938. Der Wiener"
        ),
        Some(2021)
    );
    assert_eq!(
        year_of("Titel", "Österreich, 1938. Der Wiener Lebemann"),
        None
    );
    assert_eq!(
        year_of("Folge (4433)", ""),
        None,
        "Folgennummer ist kein Jahr"
    );
    assert_eq!(year_of("Titel", ""), None);
    assert_eq!(
        year_of("Zukunft (2999)", ""),
        None,
        "ausserhalb des Bereichs"
    );
    assert_eq!(year_of("Alt (1850)", ""), None);
}

#[test]
fn open_xz_round_trips() {
    let mut packed = Vec::new();
    {
        let mut enc = liblzma::write::XzEncoder::new(&mut packed, 1);
        enc.write_all(SAMPLE.as_bytes()).unwrap();
        enc.finish().unwrap();
    }
    assert!(packed.len() < SAMPLE.len());

    let mut plain = String::new();
    open_xz(packed.as_slice())
        .read_to_string(&mut plain)
        .unwrap();
    assert_eq!(plain, SAMPLE);

    let mut n = 0;
    read_filmliste(open_xz(packed.as_slice()), |_| n += 1).unwrap();
    assert_eq!(n, 37);
}

#[test]
fn rejects_input_without_a_list() {
    assert!(read_filmliste(&b"{}"[..], |_| {}).is_err());
    assert!(read_filmliste(&b"keine Liste"[..], |_| {}).is_err());
}

#[test]
fn broadcast_date_is_read() {
    let (entries, _) = read_sample();
    let e = find(&entries, "Siebenschläfer");
    assert_eq!(e.aired, Some(jiff::civil::date(2026, 12, 28)));
    assert_eq!(
        find(&entries, "Dann sind wir Helden").aired,
        Some(jiff::civil::date(2026, 12, 27))
    );
}

#[test]
fn unreadable_broadcast_date_is_none() {
    for date in [
        "",
        "31.02.2026",
        "2026-12-27",
        "27.12",
        "27.12.2026.1",
        "x.y.z",
    ] {
        let list = format!(
            r#"{{"Filmliste":["x"],"X":["ARD","Tatort","Titel","{date}","","01:00:00","","","https://a/b.mp4","","","","","","","","","","",""]}}"#
        );
        let mut entries = Vec::new();
        read_filmliste(list.as_bytes(), |e| entries.push(e)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].aired, None, "{date:?}");
    }
}

#[test]
fn episode_name_candidates_hold_the_core_name() {
    use normalize::episode_name_candidates as c;
    assert_eq!(
        c("Eisner & Fellner - 63 - Dann sind wir Helden"),
        [
            "eisner fellner 63 dann sind wir helden",
            "dann sind wir helden"
        ]
    );
    assert_eq!(
        c("Winkler & Schnabel – 19 – Siebenschläfer")[1],
        "siebenschlafer"
    );
    assert_eq!(c("Abwärts in den Tod"), ["abwarts in den tod"]);
    assert_eq!(c("Der Fall (1/2)"), ["der fall 1 2", "der fall"]);
    assert_eq!(c("Der Fall (S04/E24)"), ["der fall s04 e24", "der fall"]);
    assert_eq!(c("Der Fall S04E24"), ["der fall s04e24", "der fall"]);
    assert_eq!(c("Der Fall #7"), ["der fall 7", "der fall"]);
    // A dash without spaces is part of the name.
    assert_eq!(c("Rosenheim-Cops"), ["rosenheim cops"]);
    // Mere counters never identify an episode.
    for name in [
        "Folge 3",
        "Folge 3 (1/2)",
        "(1/2)",
        "S01E02",
        "#4",
        "12",
        "",
    ] {
        assert!(c(name).is_empty(), "{name:?}: {:?}", c(name));
    }
    assert_eq!(c("Die Reise - Teil 2"), ["die reise teil 2"]);
}

#[test]
fn entry_episode_candidates_drop_series_heads_and_counters() {
    let c = |title: &str, topic: &str, series: &str| {
        normalize::entry_episode_candidates(title, topic, &[series.to_owned()])
    };
    let rosenheim = c(
        "Die Rosenheim-Cops (24/30): Abwärts in den Tod",
        "Die Rosenheim-Cops Staffel 4",
        "die rosenheim cops",
    );
    assert!(rosenheim.contains(&"abwarts in den tod".to_owned()));
    assert!(rosenheim.contains(&"die rosenheim cops 24 30 abwarts in den tod".to_owned()));
    let tatort = c(
        "Tatort: Dann sind wir Helden",
        "Tatort aus Österreich",
        "tatort",
    );
    assert_eq!(
        tatort,
        ["tatort dann sind wir helden", "dann sind wir helden"]
    );
    // The head may be the whole topic or another series title.
    assert!(c("Tatort Syrien: X", "Tatort Syrien", "tatort").contains(&"x".to_owned()));
    // Another head belongs to the title.
    assert_eq!(
        c("Berlin: Alexanderplatz", "Filme", "tatort"),
        ["berlin alexanderplatz"]
    );
    // The beginning of the topic alone is not enough.
    assert_eq!(
        c("Tatort: X", "Tatort aus Österreich", "polizeiruf 110"),
        ["tatort x"]
    );
    assert_eq!(
        c("Abwärts (2/3)", "Krimi", "krimi"),
        ["abwarts 2 3", "abwarts"]
    );
    assert!(c("Folge 3", "Tatort", "tatort").is_empty());
    assert_eq!(c("Tatort: Folge 3", "Tatort", "tatort"), ["tatort folge 3"]);
}

#[test]
fn entry_episode_candidates_drop_promotional_suffixes() {
    let c = |title: &str| {
        normalize::entry_episode_candidates(
            title,
            "Die Rosenheim-Cops",
            &["die rosenheim cops".to_owned()],
        )
    };
    // ZDF's entry for Rosenheim-Cops S26E01, plain and as its AD cut.
    for title in [
        "Tod im Tiny House - Neue Folgen (S26/E01)",
        "Tod im Tiny House - Neue Folgen (S26/E01) (Audiodeskription)",
    ] {
        let got = c(title);
        assert!(
            got.contains(&"tod im tiny house".to_owned()),
            "{title}: {got:?}"
        );
    }
    // Every phrase of the list, either dash, case and counters ignored.
    for tail in [
        "Neue Folge",
        "neue folgen",
        "Staffelfinale",
        "Staffelauftakt",
        "Finale",
        "Doppelfolge",
        "Erstausstrahlung",
        "Zum ersten Mal im TV",
        "NEUE FOLGE S26E01",
    ] {
        for dash in [" - ", " – "] {
            let title = format!("Der letzte Ton{dash}{tail}");
            let got = c(&title);
            assert!(
                got.contains(&"der letzte ton".to_owned()),
                "{title}: {got:?}"
            );
        }
    }
    // The full title stays a candidate.
    assert!(
        c("Tod im Tiny House - Neue Folgen (S26/E01)")
            .contains(&"tod im tiny house neue folgen".to_owned())
    );
    // Any other ` - ` tail is part of the name.
    assert_eq!(c("Mord - Teil 2"), ["mord teil 2"]);
    assert_eq!(c("Liebe - Neue Wege"), ["liebe neue wege"]);
    assert_eq!(c("Finale"), ["finale"]);
    assert_eq!(c("Das große Finale - Teil 1"), ["das grosse finale teil 1"]);
    assert_eq!(
        c("Tod im Tiny House - Neue Folgen und alte Fälle"),
        ["tod im tiny house neue folgen und alte falle"]
    );
}

#[test]
fn counter_numbers_need_season_and_episode() {
    use normalize::counter_numbers as n;
    assert_eq!(
        n(
            "Die Rosenheim-Cops (24/30): Abwärts in den Tod",
            "Die Rosenheim-Cops Staffel 4"
        ),
        Some((4, 24))
    );
    assert_eq!(n("X (3/8)", "Serie - STAFFEL 12"), Some((12, 3)));
    assert_eq!(n("X (24/30)", "Die Rosenheim-Cops"), None);
    assert_eq!(n("X", "Die Rosenheim-Cops Staffel 4"), None);
    assert_eq!(n("X (2026)", "Serie Staffel 4"), None);
    assert_eq!(n("X (1/2)", "Meisterstaffel 4"), None);
}

#[test]
fn counter_numbers_read_season_and_episode_from_the_title() {
    use normalize::counter_numbers as n;
    // ZDF: `(S<s>/E<e>)` in the title, the topic is the bare series.
    assert_eq!(
        n("Das Rätsel um Frau Well (S26/E13)", "Die Rosenheim-Cops"),
        Some((26, 13))
    );
    assert_eq!(n("X (S04/E24)", "Serie Staffel 4"), Some((4, 24)));
    assert_eq!(n("X (s4 / e7)", "Serie"), Some((4, 7)));
    // `S<s>E<e>` as a word, as `strip_counters` knows it.
    assert_eq!(n("X - S04E24", "Serie"), Some((4, 24)));
    assert_eq!(n("S26E13: X", "Serie"), Some((26, 13)));
    // A topic that names another season contradicts: nothing.
    assert_eq!(n("X (S04/E24)", "Serie Staffel 5"), None);
    // No counters.
    assert_eq!(n("Sesame (Extra)", "Serie"), None);
    assert_eq!(n("Seen", "Serie"), None);
}

fn variant_under(topic: &str, title: &str) -> Variant {
    let list = format!(
        r#"{{"Filmliste":["x"],"X":["SRF","{topic}","{title}","","","01:00:00","","","https://a/b.mp4","","","","","","","","","","",""]}}"#
    );
    let mut entries = Vec::new();
    read_filmliste(list.as_bytes(), |e| entries.push(e)).unwrap();
    assert_eq!(entries.len(), 1, "{topic:?} {title:?}");
    entries[0].variant
}

#[test]
fn a_topic_naming_a_cut_sets_the_variant() {
    use Variant::{AudioDescription, PlainLanguage, SignLanguage};
    for (topic, variant) in [
        ("Rundschau in Gebärdensprache", SignLanguage),
        ("Einsatz im Tierspital mit Gebärdensprache", SignLanguage),
        ("Wahlen (Gebärdensprache)", SignLanguage),
        ("Gebärdensprache", SignLanguage),
        ("SRFglobal mit gesprochenen Untertiteln", AudioDescription),
        ("DOK mit gesprochene Untertitel", AudioDescription),
        ("Tatort mit Audiodeskription", AudioDescription),
        ("Hörfilm", AudioDescription),
        ("Filme als Hörfassung", AudioDescription),
        ("Nachrichten in Einfacher Sprache", PlainLanguage),
        ("Filme in klarer Sprache", PlainLanguage),
        ("Klare Sprache", PlainLanguage),
        ("Magazin in leichter Sprache", PlainLanguage),
    ] {
        assert_eq!(variant_under(topic, "Titel"), variant, "{topic}");
    }
}

#[test]
fn an_ordinary_topic_stays_normal() {
    for topic in [
        "Die Sprache der Tiere",
        "Sprache",
        "Untertitelung",
        "Städte am Meer - Originale Sprachfassungen",
        "Österreichs Originale",
    ] {
        assert_eq!(variant_under(topic, "Titel"), Variant::Normal, "{topic}");
    }
}

#[test]
fn a_cut_marker_in_the_title_wins_over_the_topic() {
    assert_eq!(
        variant_under("DOK in Gebärdensprache", "Titel (Audiodeskription)"),
        Variant::AudioDescription
    );
    assert_eq!(
        variant_under("DOK in Gebärdensprache", "Titel (OV)"),
        Variant::Original
    );
}
