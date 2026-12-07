//! The request and status entries of the add-on's stream list: what a
//! profile that may request sees when no source has the title.
//!
//! Every entry plays a request link (the fallback for apps that do not know
//! the marker) and carries the marker `behaviorHints.tivioRequest` for the
//! Tivio apps (contract: `docs/app-request-contract.md`): the state, a
//! `statusUrl` and, while requestable, the entry's `requestUrl`. No `bingeGroup`: the player must never pick one by itself
//! for the next episode.

use serde_json::{Value, json};

use super::lang::lang_code;
use super::link::{
    RequestKind, RequestTarget, request_link, request_url, seal_request, status_link,
};
use super::status::{RequestStatus, status_json};
use crate::db::ProfileRef;
use crate::i18n::Lang;

/// Version of the marker `behaviorHints.tivioRequest`.
pub const MARKER_VERSION: u32 = 1;

/// What the entries of one page are made from.
pub struct EntryContext<'a> {
    pub public_url: &'a str,
    /// The add-on key the list was asked with.
    pub key: &'a str,
    pub secret: &'a [u8; 32],
    pub profile: ProfileRef,
    pub lang: Lang,
    /// Stremio type and id of the page (`movie/tt123`, `series/tmdb:1399:1:2`).
    pub stremio_id: &'a str,
    pub tmdb: u64,
    /// The opened episode's season; `None` for a movie.
    pub season: Option<u32>,
    /// The opened episode's number; `None` for a movie.
    pub episode: Option<u32>,
    /// Season and episode as the app shows them, when they differ from
    /// `season`/`episode` (a series in DVD or absolute order: the request
    /// keeps the aired numbers Sonarr counts in, the labels name the shown
    /// ones). `None`: the labels name `season`/`episode`.
    pub shown: Option<(u32, u32)>,
    /// The title's name, if TMDB told it.
    pub title_name: Option<&'a str>,
    /// Unix seconds (issue time of the links).
    pub now: i64,
}

/// The entries for `status`: request entries while requestable (movie: one;
/// episode: the episode, then its season unless the app shows the episode
/// in another season, see [`EntryContext::shown`]), else one status entry.
pub fn entries(ctx: &EntryContext, status: &RequestStatus) -> Vec<Value> {
    let status_blob = seal_request(ctx.secret, ctx.key, &target(ctx, RequestKind::Status));
    let status_url = status_link(ctx.public_url, ctx.key, &status_blob);
    let kinds: Vec<RequestKind> = match (status, ctx.season, ctx.episode) {
        (RequestStatus::Requestable, None, _) => vec![RequestKind::Movie],
        // No season entry when the app shows the episode in another
        // season than the aired one Sonarr would get (DVD S10E21 = aired
        // special S0E7): its label could not say what it requests.
        (RequestStatus::Requestable, Some(_), Some(_)) if other_season(ctx) => {
            vec![RequestKind::Episode]
        }
        (RequestStatus::Requestable, Some(_), Some(_)) => {
            vec![RequestKind::Episode, RequestKind::Season]
        }
        (RequestStatus::Requestable, Some(_), None) => vec![RequestKind::Season],
        _ => vec![RequestKind::Status],
    };
    kinds
        .into_iter()
        .map(|k| entry(ctx, k, status, &status_blob, &status_url))
        .collect()
}

/// The sealed content of the link of an entry of `kind`.
fn target(ctx: &EntryContext, kind: RequestKind) -> RequestTarget {
    RequestTarget {
        k: kind,
        i: ctx.stremio_id.to_owned(),
        m: Some(ctx.tmdb),
        s: match kind {
            RequestKind::Movie => None,
            RequestKind::Episode | RequestKind::Season | RequestKind::Status => ctx.season,
        },
        e: match kind {
            RequestKind::Episode => ctx.episode,
            _ => None,
        },
        ls: match kind {
            RequestKind::Movie => None,
            _ => label_numbers(ctx).map(|(s, _)| s),
        },
        // A status link names the episode when the app shows it in
        // another season (its season would not say what it is about).
        le: match kind {
            RequestKind::Episode => label_numbers(ctx).map(|(_, e)| e),
            RequestKind::Status if other_season(ctx) => label_numbers(ctx).map(|(_, e)| e),
            _ => None,
        },
        u: ctx.profile.user_id,
        p: ctx.profile.profile_index,
        l: lang_code(ctx.lang).to_owned(),
        t: ctx.now,
    }
}

fn entry(
    ctx: &EntryContext,
    kind: RequestKind,
    status: &RequestStatus,
    status_blob: &str,
    status_url: &str,
) -> Value {
    let blob = match kind {
        RequestKind::Status => status_blob.to_owned(),
        _ => seal_request(ctx.secret, ctx.key, &target(ctx, kind)),
    };
    let (season, episode) = match label_numbers(ctx) {
        Some((s, e)) => (Some(s), Some(e)),
        None => (ctx.season, ctx.episode),
    };
    let episode = match kind {
        RequestKind::Status if !other_season(ctx) => None,
        _ => episode,
    };
    let label = label(ctx.lang, kind, status, season, episode);
    let title = match ctx.title_name {
        Some(name) => format!("{label}\n{name}"),
        None => label.clone(),
    };
    let mut marker = status_json(status, &label);
    marker["version"] = json!(MARKER_VERSION);
    marker["kind"] = json!(marker_kind(kind, ctx.season));
    if *status == RequestStatus::Requestable {
        marker["requestUrl"] = json!(request_url(ctx.public_url, ctx.key, &blob));
    }
    marker["statusUrl"] = json!(status_url);
    // `statusUrl` also answers as Server-Sent Events (`super::live`).
    marker["live"] = json!(true);
    json!({
        "name": "Tivio",
        "title": title,
        "url": request_link(ctx.public_url, ctx.key, &blob),
        "behaviorHints": { "tivioRequest": marker },
    })
}

/// The app shows the episode in another season than the aired one: no
/// season entry, and a status link names the episode.
fn other_season(ctx: &EntryContext) -> bool {
    label_numbers(ctx).is_some_and(|(shown, _)| Some(shown) != ctx.season)
}

/// The shown numbers when they differ from the requested ones
/// ([`EntryContext::shown`]).
fn label_numbers(ctx: &EntryContext) -> Option<(u32, u32)> {
    ctx.shown
        .filter(|&shown| ctx.season.is_some() && Some(shown) != ctx.season.zip(ctx.episode))
}

/// The `kind` of the marker: a status entry is about the movie or the
/// opened episode's season.
fn marker_kind(kind: RequestKind, season: Option<u32>) -> &'static str {
    match kind {
        RequestKind::Movie => "movie",
        RequestKind::Episode => "episode",
        RequestKind::Season => "season",
        RequestKind::Status if season.is_some() => "season",
        RequestKind::Status => "movie",
    }
}

/// The text of an entry of `kind` in `status` (without the title's name);
/// `season` and `episode` are the opened episode's.
pub fn label(
    lang: Lang,
    kind: RequestKind,
    status: &RequestStatus,
    season: Option<u32>,
    episode: Option<u32>,
) -> String {
    let t = lang.texts();
    let number = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
    let season_text = |n: Option<u32>| t.request_season.replace("{n}", &number(n));
    match status {
        RequestStatus::Requestable => match kind {
            RequestKind::Movie => t.request_movie.to_owned(),
            RequestKind::Episode => t.request_episode.replace("{n}", &number(episode)),
            RequestKind::Season => season_text(season),
            RequestKind::Status if episode.is_some() => {
                t.request_episode.replace("{n}", &number(episode))
            }
            RequestKind::Status if season.is_some() => season_text(season),
            RequestKind::Status => t.request_movie.to_owned(),
        },
        RequestStatus::Requested
        | RequestStatus::WaitingRelease {
            available_from: None,
        } => t.request_requested.to_owned(),
        RequestStatus::Downloading {
            progress,
            time_left,
            ..
        } => {
            let mut text = t.request_downloading.replace("{p}", &progress.to_string());
            if let Some(left) = time_left.as_deref().and_then(remaining) {
                text.push_str(&t.request_eta.replace("{eta}", &left));
            }
            text
        }
        RequestStatus::Importing => t.request_importing.to_owned(),
        RequestStatus::WaitingRelease {
            available_from: Some(date),
        } => t
            .request_waiting
            .replace("{date}", &release_day(lang, date)),
        RequestStatus::AvailableSoon => t.request_available_soon.to_owned(),
        RequestStatus::Available => t.request_available.to_owned(),
        RequestStatus::Error => t.request_failed.to_owned(),
        RequestStatus::RateLimited => t.request_rate_limited.to_owned(),
    }
}

/// `timeleft` (`HH:MM:SS` or `d.HH:MM:SS`) as text: under an hour
/// `{m} min`, else `{h} h {mm} min` (started minutes count). `None` when it
/// does not parse.
fn remaining(timeleft: &str) -> Option<String> {
    let (days, clock) = match timeleft.split_once('.') {
        Some((d, rest)) if !rest.contains('.') && rest.matches(':').count() == 2 => {
            (d.parse::<u64>().ok()?, rest)
        }
        _ => (0, timeleft),
    };
    let mut parts = clock.split(':');
    let mut next = || parts.next()?.trim().parse::<u64>().ok();
    let (h, m, s) = (next()?, next()?, next()?);
    let secs = days * 86_400 + h * 3600 + m * 60 + s;
    let minutes = secs.div_ceil(60);
    Some(if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {:02} min", minutes / 60, minutes % 60)
    })
}

/// `YYYY-MM-DD` as the language writes a day (`15.01.2027`, `2027-01-15`);
/// unchanged if it does not parse.
fn release_day(lang: Lang, date: &str) -> String {
    let Ok(day) = date.parse::<jiff::civil::Date>() else {
        return date.to_owned();
    };
    match lang {
        Lang::De => day.strftime("%d.%m.%Y").to_string(),
        Lang::En => day.strftime("%Y-%m-%d").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requests::link::open_request;

    const SECRET: [u8; 32] = [5u8; 32];
    const NOW: i64 = 1_800_000_000;

    fn ctx<'a>(lang: Lang, season: Option<u32>, title_name: Option<&'a str>) -> EntryContext<'a> {
        EntryContext {
            public_url: "https://tivio.example/",
            key: "KEY",
            secret: &SECRET,
            profile: ProfileRef {
                user_id: uuid::Uuid::from_u128(9),
                profile_index: 2,
            },
            lang,
            stremio_id: if season.is_some() {
                "series/tt944947:1:2"
            } else {
                "movie/tt0133093"
            },
            tmdb: if season.is_some() { 1399 } else { 603 },
            season,
            episode: season.map(|_| 2),
            shown: None,
            title_name,
            now: NOW,
        }
    }

    fn target_of(entry: &Value) -> RequestTarget {
        let url = entry["url"].as_str().unwrap();
        let blob = url
            .strip_prefix("https://tivio.example/addon/KEY/anfrage/")
            .and_then(|b| b.strip_suffix(".mp4"))
            .unwrap();
        open_request(&SECRET, "KEY", blob, NOW).unwrap()
    }

    #[test]
    fn requestable_movie_gives_one_entry() {
        let list = entries(
            &ctx(Lang::En, None, Some("The Matrix")),
            &RequestStatus::Requestable,
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["name"], "Tivio");
        assert_eq!(list[0]["title"], "Request movie\nThe Matrix");
        let marker = &list[0]["behaviorHints"]["tivioRequest"];
        let request_url = marker["requestUrl"].as_str().unwrap();
        let status_url = marker["statusUrl"].as_str().unwrap();
        assert_eq!(list[0]["url"], format!("{request_url}.mp4"));
        assert_eq!(
            list[0]["behaviorHints"],
            json!({"tivioRequest": {
                "version": 1, "kind": "movie", "state": "requestable", "label": "Request movie",
                "requestUrl": request_url, "statusUrl": status_url, "live": true
            }})
        );
        let status = open_request(
            &SECRET,
            "KEY",
            status_url
                .strip_prefix("https://tivio.example/addon/KEY/anfrage-stand/")
                .unwrap(),
            NOW,
        )
        .unwrap();
        assert_eq!(status.k, RequestKind::Status);
        assert_eq!(
            (status.i.as_str(), status.m),
            ("movie/tt0133093", Some(603))
        );
        let target = target_of(&list[0]);
        assert_eq!(target.k, RequestKind::Movie);
        assert_eq!(
            (target.i.as_str(), target.m, target.s),
            ("movie/tt0133093", Some(603), None)
        );
        assert_eq!((target.p, target.l.as_str(), target.t), (2, "en", NOW));
    }

    #[test]
    fn requestable_episode_gives_episode_and_season_without_binge_group() {
        let list = entries(&ctx(Lang::De, Some(1), None), &RequestStatus::Requestable);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["title"], "Folge 2 anfragen");
        assert_eq!(list[1]["title"], "Staffel 1 anfragen");
        assert_eq!(list[0]["behaviorHints"]["tivioRequest"]["kind"], "episode");
        assert_eq!(list[1]["behaviorHints"]["tivioRequest"]["kind"], "season");
        for e in &list {
            let hints = e["behaviorHints"].as_object().unwrap();
            assert_eq!(hints.keys().collect::<Vec<_>>(), vec!["tivioRequest"]);
        }
        let (episode, season) = (target_of(&list[0]), target_of(&list[1]));
        assert_eq!(
            (episode.k, episode.s, episode.e),
            (RequestKind::Episode, Some(1), Some(2))
        );
        assert_eq!(
            (season.k, season.s, season.e),
            (RequestKind::Season, Some(1), None)
        );
        assert_eq!(episode.scope(), "episode:1399:1:2");
        assert_eq!(season.scope(), "season:1399:1");

        // Both share one status URL; each has its own request URL.
        let m = |i: usize| &list[i]["behaviorHints"]["tivioRequest"];
        assert_eq!(m(0)["statusUrl"], m(1)["statusUrl"]);
        assert_ne!(m(0)["requestUrl"], m(1)["requestUrl"]);

        let list = entries(&ctx(Lang::En, Some(1), None), &RequestStatus::Requestable);
        assert_eq!(list[0]["title"], "Request episode 2");
        assert_eq!(list[1]["title"], "Request season 1");
        // Never a whole-series entry.
        assert!(
            list.iter()
                .all(|e| e["behaviorHints"]["tivioRequest"]["kind"] != "series")
        );
    }

    /// A series shown in DVD order: the labels name the shown numbers, the
    /// links keep the aired ones (Sonarr); the status link's label too.
    #[test]
    fn shown_numbers_label_the_entries_of_aired_numbers() {
        // Aired S0E7 (a TVDB special), shown as DVD S10E21.
        let mut c = ctx(Lang::De, Some(0), None);
        c.episode = Some(7);
        c.shown = Some((10, 21));
        let list = entries(&c, &RequestStatus::Requestable);
        // Only the episode: a season entry would request aired season 0.
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["title"], "Folge 21 anfragen");
        assert_eq!(
            list[0]["behaviorHints"]["tivioRequest"]["label"],
            "Folge 21 anfragen"
        );
        let episode = target_of(&list[0]);
        assert_eq!(
            (episode.s, episode.e, episode.ls, episode.le),
            (Some(0), Some(7), Some(10), Some(21))
        );
        assert_eq!(episode.scope(), "episode:1399:0:7");
        let answer = crate::requests::web::contract_json(&episode, &RequestStatus::Requestable);
        assert_eq!(answer["label"], "Folge 21 anfragen");
        // The status link (about aired season 0) names the shown episode.
        let status_url = list[0]["behaviorHints"]["tivioRequest"]["statusUrl"]
            .as_str()
            .unwrap();
        let status = open_request(
            &SECRET,
            "KEY",
            status_url
                .strip_prefix("https://tivio.example/addon/KEY/anfrage-stand/")
                .unwrap(),
            NOW,
        )
        .unwrap();
        assert_eq!(
            (status.s, status.ls, status.le),
            (Some(0), Some(10), Some(21))
        );
        let answer = crate::requests::web::contract_json(&status, &RequestStatus::Requestable);
        assert_eq!(answer["label"], "Folge 21 anfragen");

        // Same season, other number (DVD S1E3 = aired S1E2): both entries.
        let mut c = ctx(Lang::De, Some(1), None);
        c.shown = Some((1, 3));
        let list = entries(&c, &RequestStatus::Requestable);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["title"], "Folge 3 anfragen");
        assert_eq!(list[1]["title"], "Staffel 1 anfragen");
        let season = target_of(&list[1]);
        assert_eq!((season.s, season.ls), (Some(1), Some(1)));

        // Equal numbers (aired order) leave the links as they were.
        let mut c = ctx(Lang::De, Some(1), None);
        c.shown = Some((1, 2));
        let list = entries(&c, &RequestStatus::Requestable);
        assert_eq!(list[0]["title"], "Folge 2 anfragen");
        let episode = target_of(&list[0]);
        assert_eq!((episode.ls, episode.le), (None, None));
    }

    #[test]
    fn status_entry_has_progress_and_label() {
        let list = entries(
            &ctx(Lang::De, None, Some("The Matrix")),
            &RequestStatus::Downloading {
                progress: 45,
                time_left: Some("00:12:00".into()),
                eta: Some("2026-12-03T12:12:00Z".into()),
            },
        );
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0]["title"],
            "Wird geladen – 45 % · noch 12 min\nThe Matrix"
        );
        let marker = &list[0]["behaviorHints"]["tivioRequest"];
        let status_url = marker["statusUrl"].as_str().unwrap();
        assert_eq!(
            marker,
            &json!({
                "version": 1, "kind": "movie", "state": "downloading", "progress": 45,
                "eta": "2026-12-03T12:12:00Z", "label": "Wird geladen – 45 % · noch 12 min",
                "statusUrl": status_url, "live": true
            })
        );
        // The entry plays its status link; no request URL.
        assert_eq!(
            list[0]["url"],
            format!("{}.mp4", status_url.replace("/anfrage-stand/", "/anfrage/"))
        );
        assert_eq!(target_of(&list[0]).k, RequestKind::Status);

        // An episode's status entry is about its season.
        let list = entries(&ctx(Lang::En, Some(1), None), &RequestStatus::Requested);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["title"], "Requested – searching");
        assert_eq!(list[0]["behaviorHints"]["tivioRequest"]["kind"], "season");
        let target = target_of(&list[0]);
        assert_eq!((target.k, target.s), (RequestKind::Status, Some(1)));
    }

    #[test]
    fn waiting_release_formats_date_per_language() {
        let waiting = RequestStatus::WaitingRelease {
            available_from: Some("2027-01-15".into()),
        };
        assert_eq!(
            label(Lang::De, RequestKind::Status, &waiting, None, None),
            "Angefragt – erscheint am 15.01.2027"
        );
        assert_eq!(
            label(Lang::En, RequestKind::Status, &waiting, None, None),
            "Requested – releases on 2027-01-15"
        );
        let list = entries(&ctx(Lang::De, None, None), &waiting);
        assert_eq!(
            list[0]["behaviorHints"]["tivioRequest"]["availableFrom"],
            "2027-01-15"
        );
        // Without a date: searching.
        assert_eq!(
            label(
                Lang::De,
                RequestKind::Status,
                &RequestStatus::WaitingRelease {
                    available_from: None
                },
                None,
                None
            ),
            "Angefragt – wird gesucht"
        );
    }

    #[test]
    fn other_labels() {
        let l = |lang, s: RequestStatus| label(lang, RequestKind::Status, &s, None, None);
        assert_eq!(l(Lang::De, RequestStatus::Importing), "Wird übernommen");
        assert_eq!(l(Lang::En, RequestStatus::Importing), "Importing");
        assert_eq!(
            l(Lang::De, RequestStatus::AvailableSoon),
            "Vorhanden – erscheint in Kürze"
        );
        assert_eq!(
            l(Lang::En, RequestStatus::AvailableSoon),
            "Available – shows up shortly"
        );
        assert_eq!(
            l(
                Lang::En,
                RequestStatus::Downloading {
                    progress: 3,
                    time_left: Some("01:05:00".into()),
                    eta: None
                }
            ),
            "Downloading – 3 % · 1 h 05 min left"
        );
        assert_eq!(
            l(
                Lang::En,
                RequestStatus::Downloading {
                    progress: 3,
                    time_left: None,
                    eta: None
                }
            ),
            "Downloading – 3 %"
        );
    }

    #[test]
    fn remaining_time_forms() {
        assert_eq!(remaining("00:12:00").as_deref(), Some("12 min"));
        assert_eq!(remaining("00:11:30").as_deref(), Some("12 min"));
        assert_eq!(remaining("00:59:59").as_deref(), Some("1 h 00 min"));
        assert_eq!(remaining("02:03:00").as_deref(), Some("2 h 03 min"));
        assert_eq!(remaining("1.02:03:00").as_deref(), Some("26 h 03 min"));
        assert_eq!(remaining("00:00:00").as_deref(), Some("0 min"));
        assert_eq!(remaining("soon"), None);
        assert_eq!(remaining("1:2"), None);
    }
}
