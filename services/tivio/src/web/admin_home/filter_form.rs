//! The filter fields of a row's or folder's card (template
//! `admin_home_filters.html`): reading them from a form and showing them.
//!
//! Field names carry the card's key (a row id or a folder id): `ff:<k>`
//! marks that the form carries the filters, then `frel:<k>` (release),
//! `fmr:<k>` (lowest rating), `fmv:<k>` (fewest votes), `fyf:<k>`/`fyt:<k>`
//! (years), `flang:<k>`, `fg:<k>:<genre>` (`in`, `out` or empty; only when
//! `fgs:<k>` says the genre list was shown), `ffsk:<k>` (highest age
//! rating: a certification of the server's country, or [`KEEP`]), `fso:<k>` (order),
//! `fnp:<k>` (hide titles without poster) and `flim:<k>` (most titles).
//!
//! What a card offers depends on its source ([`Shape`]): the order only for
//! TMDB discover queries, the release only where movies are shown, years
//! and genres not in a folder's TMDB rule's filters (the rule's own genre
//! row offers wanted and excluded genres).
//! A field a card does not offer keeps its stored value.
//!
//! The age ratings offered are the server country's ladder
//! ([`crate::certifications`]; [`Ratings`]). A stored limit of another
//! country (or one no longer on the ladder) is offered as [`KEEP`], so
//! saving the card keeps it, and the card warns that it hides everything.

use std::time::Duration;

use super::form_value;
use crate::AppState;
use crate::certifications::{self, Cert};
use crate::home_source::{FilterError, Filters, MaxRating, ReleaseStatus, Sort};
use crate::i18n::Texts;
use crate::tmdb_discover::Kind;

/// The value of the age-rating choice that keeps the stored limit (one of
/// another country or no longer on the ladder).
pub(crate) const KEEP: &str = "keep";
/// Longest wait of the page for a country's ladder.
const LADDER_WAIT: Duration = Duration::from_secs(3);

/// The server's country and its ladders (`None`: not known now).
pub(crate) struct Ratings {
    pub country: String,
    pub movie: Option<Vec<Cert>>,
    pub series: Option<Vec<Cert>>,
}

impl Ratings {
    /// The country ([`crate::locale::country`]) and its ladders, each
    /// waited for at most [`LADDER_WAIT`].
    pub(crate) async fn load(state: &AppState) -> Ratings {
        let country = crate::locale::country(state).await;
        let get = |kind| {
            let country = country.clone();
            async move {
                tokio::time::timeout(LADDER_WAIT, certifications::ladder(state, kind, &country))
                    .await
                    .ok()
                    .and_then(Result::ok)
            }
        };
        let (movie, series) = tokio::join!(get(Kind::Movie), get(Kind::Series));
        Ratings {
            country,
            movie,
            series,
        }
    }

    /// The ladder of a title of `kind`.
    pub(crate) fn of(&self, kind: Kind) -> Option<&[Cert]> {
        match kind {
            Kind::Movie => self.movie.as_deref(),
            Kind::Series => self.series.as_deref(),
        }
    }

    /// The ladder a card of `kind` (`movie`, `series`, `mixed`) offers: a
    /// mixed card offers the movie ladder (in Germany the same).
    pub(crate) fn of_card(&self, kind: &str) -> Option<&[Cert]> {
        match kind {
            "series" => self.of(Kind::Series),
            _ => self.of(Kind::Movie),
        }
    }

    /// The message of a refused choice.
    pub(crate) fn refusal(&self, t: &'static Texts) -> &'static str {
        if self.country == certifications::GERMANY {
            t.home_filter_err_fsk
        } else {
            t.home_filter_err_cert
        }
    }
}

/// A choice of the age-rating select.
pub(crate) struct RatingChoice {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// Which fields a card offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Release status (movies are shown).
    pub release: bool,
    /// Order (TMDB discover sources only).
    pub sort: bool,
    /// Years.
    pub years: bool,
    /// Genres at all (a folder's TMDB rule shows them in its own row).
    pub genres: bool,
    /// Wanted genres, else only excluded ones.
    pub genres_in: bool,
}

pub(crate) struct Choice {
    pub value: &'static str,
    pub label: &'static str,
    pub selected: bool,
}

pub(crate) struct GenreChoice {
    pub id: u32,
    pub name: String,
    /// `in`, `out` or empty.
    pub state: &'static str,
}

/// The filter fields of a card as shown.
pub(crate) struct FilterView {
    pub key: String,
    pub shape: Shape,
    pub releases: Vec<Choice>,
    pub min_rating: String,
    pub min_votes: String,
    pub year_from: String,
    pub year_to: String,
    pub language: String,
    /// The genre list is known (else the stored genres stay).
    pub genres_shown: bool,
    pub genres: Vec<GenreChoice>,
    pub fsks: Vec<RatingChoice>,
    /// The stored limit hides every title (another country's, or no longer
    /// on the ladder): the warning shown.
    pub rating_foreign: Option<String>,
    /// A mixed card outside Germany: its limit is on the movie ladder, so
    /// series are hidden.
    pub mixed_series_hidden: bool,
    /// The country's ladder is not known now.
    pub ratings_unavailable: bool,
    pub sorts: Vec<Choice>,
    pub no_poster: bool,
    pub limit: String,
    /// The card's summary of the filters ("Keine Filter", "FSK bis 12 ·
    /// ab 7,0").
    pub summary: String,
}

fn release_value(r: ReleaseStatus) -> &'static str {
    match r {
        ReleaseStatus::Any => "any",
        ReleaseStatus::Released => "released",
        ReleaseStatus::ReleasedOrCinema => "released_or_cinema",
        ReleaseStatus::CinemaOnly => "cinema_only",
    }
}

fn sort_value(s: Sort) -> &'static str {
    match s {
        Sort::Source => "source",
        Sort::Popularity => "popularity",
        Sort::Rating => "rating",
        Sort::ReleaseDate => "release_date",
    }
}

/// A rating as typed in German or English (`7,5`, `7.5`).
fn rating_text(r: f64) -> String {
    let text = format!("{r}");
    text.replace('.', ",")
}

/// Reads the filters of card `key` from `form`, on top of `stored` (fields
/// the card does not offer keep their value). `genres` is the genre list
/// shown (`None`: not shown, the stored genres stay). The age rating must
/// be on the server country's ladder for the card's `kind` ([`Ratings::of_card`]),
/// or [`KEEP`] the stored one. `Err` is the message.
#[allow(clippy::too_many_arguments)]
pub(crate) fn read(
    t: &'static Texts,
    form: &[(String, String)],
    key: &str,
    stored: &Filters,
    shape: Shape,
    genres: Option<&[(u32, String)]>,
    ratings: &Ratings,
    kind: &str,
) -> Result<Filters, &'static str> {
    let ladder = ratings.of_card(kind);
    let text = |name: &str| {
        form_value(form, &format!("{name}:{key}"))
            .map(str::trim)
            .unwrap_or_default()
    };
    let mut f = stored.clone();
    if shape.release {
        f.release = match text("frel") {
            "" | "any" => ReleaseStatus::Any,
            "released" => ReleaseStatus::Released,
            "released_or_cinema" => ReleaseStatus::ReleasedOrCinema,
            "cinema_only" => ReleaseStatus::CinemaOnly,
            _ => return Err(t.home_filter_err_bad),
        };
    }
    f.min_rating = match text("fmr") {
        "" => None,
        r => Some(
            r.replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|r| r.is_finite())
                .ok_or(t.home_filter_err_rating)?,
        ),
    };
    f.min_votes = match text("fmv") {
        "" => None,
        v => Some(v.parse::<u32>().map_err(|_| t.home_filter_err_votes)?),
    };
    if shape.years {
        let year = |name: &str| -> Result<Option<u16>, &'static str> {
            match text(name) {
                "" => Ok(None),
                y => y
                    .parse::<u16>()
                    .map(Some)
                    .map_err(|_| t.home_filter_err_year),
            }
        };
        f.year_from = year("fyf")?;
        f.year_to = year("fyt")?;
    }
    f.language = match text("flang").to_lowercase().as_str() {
        "" => None,
        l => Some(l.to_owned()),
    };
    if shape.genres
        && let Some(list) = genres
        && super::form_has(form, &format!("fgs:{key}"))
    {
        let (mut wanted, mut excluded) = (Vec::new(), Vec::new());
        for (id, _) in list {
            let value = form_value(form, &format!("fg:{key}:{id}"))
                .map(str::trim)
                .unwrap_or_default();
            match value {
                "" => {}
                "in" if shape.genres_in => wanted.push(*id),
                "out" => excluded.push(*id),
                _ => return Err(t.home_filter_err_bad),
            }
        }
        if shape.genres_in {
            f.genres_in = wanted;
        }
        f.genres_out = excluded;
    }
    f.max_rating = match text("ffsk") {
        "" => None,
        KEEP => Some(
            stored
                .max_rating
                .clone()
                .ok_or_else(|| ratings.refusal(t))?,
        ),
        v => {
            let on_ladder = ladder.is_some_and(|l| certifications::order_of(l, v).is_some());
            if !on_ladder {
                return Err(ratings.refusal(t));
            }
            Some(MaxRating::new(&ratings.country, v))
        }
    };
    f.sort = if shape.sort {
        match text("fso") {
            "" | "source" => Sort::Source,
            "popularity" => Sort::Popularity,
            "rating" => Sort::Rating,
            "release_date" => Sort::ReleaseDate,
            _ => return Err(t.home_filter_err_bad),
        }
    } else {
        Sort::Source
    };
    f.hide_without_poster = super::form_has(form, &format!("fnp:{key}"));
    f.limit = match text("flim") {
        "" => None,
        v => Some(v.parse::<u32>().map_err(|_| t.home_filter_err_limit)?),
    };
    f.validate().map_err(|e| match e {
        FilterError::Year => t.home_filter_err_year,
        FilterError::YearOrder => t.home_filter_err_year_order,
        FilterError::Rating => t.home_filter_err_rating,
        FilterError::Language => t.home_filter_err_language,
        FilterError::GenreBoth => t.home_filter_err_bad,
        FilterError::Fsk => t.home_filter_err_fsk,
        FilterError::Limit => t.home_filter_err_limit,
    })?;
    Ok(f)
}

/// A short summary of `f` for a card's head; `country` is the server's.
pub(crate) fn summary(t: &'static Texts, f: &Filters, country: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    match f.release {
        ReleaseStatus::Any => {}
        ReleaseStatus::Released => parts.push(t.home_rel_released.to_owned()),
        ReleaseStatus::ReleasedOrCinema => parts.push(t.home_rel_released_or_cinema.to_owned()),
        ReleaseStatus::CinemaOnly => parts.push(t.home_rel_cinema_only.to_owned()),
    }
    if let Some(max) = &f.max_rating {
        let label = certifications::label(&max.country, &max.certification);
        parts.push(if max.country == country {
            t.home_sum_fsk.replace("{label}", &label)
        } else {
            t.home_sum_rating_foreign
                .replace("{label}", &label)
                .replace("{country}", &max.country)
        });
    }
    if let Some(r) = f.min_rating {
        parts.push(t.home_sum_rating.replace("{n}", &rating_text(r)));
    }
    let others = usize::from(f.min_votes.is_some())
        + usize::from(f.year_from.is_some() || f.year_to.is_some())
        + usize::from(f.language.is_some())
        + usize::from(!f.genres_in.is_empty() || !f.genres_out.is_empty())
        + usize::from(f.sort != Sort::Source)
        + usize::from(f.hide_without_poster)
        + usize::from(f.limit.is_some());
    if others > 0 {
        parts.push(t.home_sum_more.replace("{n}", &others.to_string()));
    }
    if parts.is_empty() {
        t.home_sum_no_filters.to_owned()
    } else {
        parts.join(" · ")
    }
}

/// The fields of card `key` as shown: the submitted values of a refused
/// form (`submitted`), else `stored`. The age ratings offered are the
/// ladder of the card's `kind` (see [`read`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn view(
    t: &'static Texts,
    key: &str,
    stored: &Filters,
    shape: Shape,
    genres: Option<&[(u32, String)]>,
    submitted: Option<&[(String, String)]>,
    ratings: &Ratings,
    kind: &str,
) -> FilterView {
    let ladder = ratings.of_card(kind);
    let form = submitted.filter(|f| super::form_has(f, &format!("ff:{key}")));
    let shown = |name: &str, stored: String| match form {
        Some(f) => form_value(f, &format!("{name}:{key}"))
            .unwrap_or_default()
            .to_owned(),
        None => stored,
    };
    let opt = |v: Option<String>| v.unwrap_or_default();
    let release = shown("frel", release_value(stored.release).to_owned());
    let country = ratings.country.as_str();
    // A stored limit the ladder offers is chosen as such, any other is kept.
    let stored_max = stored.max_rating.as_ref();
    let offered = stored_max.is_some_and(|max| {
        max.country == country
            && ladder.is_some_and(|l| certifications::order_of(l, &max.certification).is_some())
    });
    let stored_value = match stored_max {
        None => String::new(),
        Some(max) if offered => max.certification.clone(),
        Some(_) => KEEP.to_owned(),
    };
    let fsk = shown("ffsk", stored_value);
    let sort = shown("fso", sort_value(stored.sort).to_owned());
    let genre_state = |id: u32| -> &'static str {
        let value = match form {
            Some(f) if super::form_has(f, &format!("fgs:{key}")) => {
                form_value(f, &format!("fg:{key}:{id}")).unwrap_or_default()
            }
            _ if stored.genres_in.contains(&id) => "in",
            _ if stored.genres_out.contains(&id) => "out",
            _ => "",
        };
        match value {
            "in" => "in",
            "out" => "out",
            _ => "",
        }
    };
    let choices = |list: &[(&'static str, &'static str)], current: &str| -> Vec<Choice> {
        list.iter()
            .map(|(value, label)| Choice {
                value,
                label,
                selected: *value == current,
            })
            .collect()
    };
    let mut fsks = vec![RatingChoice {
        value: String::new(),
        label: t.home_fsk_any.to_owned(),
        selected: fsk.is_empty(),
    }];
    for c in ladder.unwrap_or_default() {
        fsks.push(RatingChoice {
            value: c.certification.clone(),
            label: certifications::label(country, &c.certification),
            selected: c.certification == fsk,
        });
    }
    if let Some(max) = stored_max.filter(|_| !offered) {
        let label = certifications::label(&max.country, &max.certification);
        let label = if max.country == country {
            label
        } else {
            format!("{label} ({}): {}", max.country, t.home_rating_other_country)
        };
        fsks.push(RatingChoice {
            value: KEEP.to_owned(),
            label,
            selected: fsk == KEEP,
        });
    }
    // A limit of another country, or one the ladder no longer holds, hides
    // every title.
    let rating_foreign = match stored_max {
        Some(max) if max.country != country => {
            Some(t.home_f_rating_foreign.replace("{country}", &max.country))
        }
        Some(max) if !offered && ladder.is_some() => Some(t.home_f_rating_off_ladder.replace(
            "{label}",
            &certifications::label(country, &max.certification),
        )),
        _ => None,
    };
    FilterView {
        key: key.to_owned(),
        shape,
        releases: choices(
            &[
                ("any", t.home_rel_any),
                ("released", t.home_rel_released),
                ("released_or_cinema", t.home_rel_released_or_cinema),
                ("cinema_only", t.home_rel_cinema_only),
            ],
            &release,
        ),
        min_rating: shown("fmr", opt(stored.min_rating.map(rating_text))),
        min_votes: shown("fmv", opt(stored.min_votes.map(|v| v.to_string()))),
        year_from: shown("fyf", opt(stored.year_from.map(|y| y.to_string()))),
        year_to: shown("fyt", opt(stored.year_to.map(|y| y.to_string()))),
        language: shown("flang", opt(stored.language.clone())),
        genres_shown: genres.is_some(),
        genres: genres
            .unwrap_or_default()
            .iter()
            .map(|(id, name)| GenreChoice {
                id: *id,
                name: name.clone(),
                state: genre_state(*id),
            })
            .collect(),
        fsks,
        rating_foreign,
        mixed_series_hidden: kind == "mixed"
            && country != certifications::GERMANY
            && stored_max.is_some(),
        ratings_unavailable: ladder.is_none(),
        sorts: choices(
            &[
                ("source", t.home_sort_source),
                ("popularity", t.home_sort_popularity),
                ("rating", t.home_sort_rating),
                ("release_date", t.home_sort_release_date),
            ],
            &sort,
        ),
        no_poster: match form {
            Some(f) => super::form_has(f, &format!("fnp:{key}")),
            None => stored.hide_without_poster,
        },
        limit: shown("flim", opt(stored.limit.map(|l| l.to_string()))),
        summary: summary(t, stored, country),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    fn form(fields: &[(&str, &str)]) -> Vec<(String, String)> {
        fields
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn de() -> Ratings {
        Ratings {
            country: "DE".to_owned(),
            movie: Some(certifications::fsk_ladder()),
            series: Some(certifications::fsk_ladder()),
        }
    }

    /// [`read`] on a German server.
    fn rd(
        t: &'static Texts,
        form: &[(String, String)],
        key: &str,
        stored: &Filters,
        shape: Shape,
        genres: Option<&[(u32, String)]>,
    ) -> Result<Filters, &'static str> {
        let ratings = de();
        read(t, form, key, stored, shape, genres, &ratings, "movie")
    }

    const ALL: Shape = Shape {
        release: true,
        sort: true,
        years: true,
        genres: true,
        genres_in: true,
    };

    #[test]
    fn reads_all_fields() {
        let t = Lang::De.texts();
        let genres = vec![(35, "Komödie".to_owned()), (27, "Horror".to_owned())];
        let f = rd(
            t,
            &form(&[
                ("ff:r", "1"),
                ("frel:r", "released"),
                ("fmr:r", "7,5"),
                ("fmv:r", "100"),
                ("fyf:r", "1990"),
                ("fyt:r", "1999"),
                ("flang:r", "KO"),
                ("fgs:r", "1"),
                ("fg:r:35", "in"),
                ("fg:r:27", "out"),
                ("ffsk:r", "12"),
                ("fso:r", "rating"),
                ("fnp:r", "1"),
                ("flim:r", "50"),
            ]),
            "r",
            &Filters::default(),
            ALL,
            Some(&genres),
        )
        .unwrap();
        assert_eq!(
            f.to_json(),
            serde_json::json!({
                "release": "released", "min_rating": 7.5, "min_votes": 100,
                "year_from": 1990, "year_to": 1999, "language": "ko",
                "genres_in": [35], "genres_out": [27],
                "max_rating": {"country": "DE", "certification": "12"},
                "sort": "rating", "hide_without_poster": true, "limit": 50
            })
        );
        // Empty fields are no filter at all (genres only when they were shown).
        let none = rd(
            t,
            &form(&[("ff:r", "1"), ("fgs:r", "1")]),
            "r",
            &f,
            ALL,
            Some(&genres),
        )
        .unwrap();
        assert!(none.is_empty(), "{none:?}");
        let kept = rd(t, &form(&[("ff:r", "1")]), "r", &f, ALL, Some(&genres)).unwrap();
        assert_eq!((kept.genres_in, kept.genres_out), (vec![35], vec![27]));
    }

    #[test]
    fn refuses_with_a_message() {
        let t = Lang::De.texts();
        for (field, value, message) in [
            ("ffsk:r", "14", t.home_filter_err_fsk),
            ("fmr:r", "11", t.home_filter_err_rating),
            ("fyf:r", "1800", t.home_filter_err_year),
            ("flang:r", "deu", t.home_filter_err_language),
            ("flim:r", "0", t.home_filter_err_limit),
            ("fmv:r", "-1", t.home_filter_err_votes),
        ] {
            let got = rd(
                t,
                &form(&[(field, value)]),
                "r",
                &Filters::default(),
                ALL,
                None,
            );
            assert_eq!(got.unwrap_err(), message, "{field}={value}");
        }
        let got = rd(
            t,
            &form(&[("fyf:r", "2000"), ("fyt:r", "1990")]),
            "r",
            &Filters::default(),
            ALL,
            None,
        );
        assert_eq!(got.unwrap_err(), t.home_filter_err_year_order);
    }

    fn us() -> Ratings {
        let ladder: Vec<Cert> = ["G", "PG", "PG-13", "R", "NC-17"]
            .iter()
            .zip(1u32..)
            .map(|(c, order)| Cert {
                certification: (*c).to_owned(),
                meaning: String::new(),
                order,
            })
            .collect();
        Ratings {
            country: "US".to_owned(),
            movie: Some(ladder),
            series: None,
        }
    }

    #[test]
    fn age_rating_of_the_country() {
        let t = Lang::De.texts();
        let ratings = us();
        let no_ladder = Ratings {
            country: "US".to_owned(),
            movie: None,
            series: None,
        };
        let read_us = |value: &str, stored: &Filters, ratings: &Ratings| {
            read(
                t,
                &form(&[("ffsk:r", value)]),
                "r",
                stored,
                ALL,
                None,
                ratings,
                "movie",
            )
        };
        let f = read_us("PG-13", &Filters::default(), &ratings).unwrap();
        assert_eq!(f.max_rating, Some(MaxRating::new("US", "PG-13")));
        // Not on the ladder (also an FSK value), or no ladder known.
        for value in ["12", "TV-14"] {
            assert_eq!(
                read_us(value, &Filters::default(), &ratings).unwrap_err(),
                t.home_filter_err_cert
            );
        }
        assert_eq!(
            read_us("PG", &Filters::default(), &no_ladder).unwrap_err(),
            t.home_filter_err_cert
        );
        // A German limit of before is offered as "keep" and kept.
        let german = Filters {
            max_rating: Some(MaxRating::fsk(12)),
            ..Filters::default()
        };
        assert_eq!(read_us(KEEP, &german, &ratings).unwrap(), german);
        assert!(read_us(KEEP, &Filters::default(), &ratings).is_err());
        let v = view(t, "r", &german, ALL, None, None, &ratings, "movie");
        let values: Vec<&str> = v.fsks.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(values, ["", "G", "PG", "PG-13", "R", "NC-17", KEEP]);
        let keep = v.fsks.last().unwrap();
        assert!(keep.selected);
        assert_eq!(keep.label, "FSK 12 (DE): andere Land-Einstellung");
        assert!(v.rating_foreign.as_deref().unwrap().contains("(DE)"));
        assert_eq!(
            v.summary,
            "bis FSK 12 (DE): anderes Land, alles ausgeblendet"
        );
        // A US limit: chosen as such, no warning.
        let own = Filters {
            max_rating: Some(MaxRating::new("US", "R")),
            ..Filters::default()
        };
        let v = view(t, "r", &own, ALL, None, None, &ratings, "movie");
        assert!(v.rating_foreign.is_none());
        let chosen: Vec<&str> = v
            .fsks
            .iter()
            .filter(|c| c.selected)
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(chosen, ["R"]);
        assert_eq!(v.summary, "bis R");
        assert!(!v.fsks.iter().any(|c| c.value == KEEP));
        // The series ladder is not known: nothing to choose but "any".
        let v = view(t, "r", &own, ALL, None, None, &ratings, "series");
        assert!(v.ratings_unavailable);
        let values: Vec<&str> = v.fsks.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(values, ["", KEEP]);
        // A US limit no longer on the ladder: kept, with a warning.
        let gone = Filters {
            max_rating: Some(MaxRating::new("US", "X")),
            ..Filters::default()
        };
        let v = view(t, "r", &gone, ALL, None, None, &ratings, "movie");
        assert!(v.fsks.last().unwrap().selected);
        assert!(
            v.rating_foreign.as_deref().unwrap().contains("„X“"),
            "{:?}",
            v.rating_foreign
        );
        // A mixed card outside Germany says that series are hidden.
        let v = view(t, "r", &own, ALL, None, None, &ratings, "mixed");
        assert!(v.mixed_series_hidden);
    }

    #[test]
    fn german_choices_as_before() {
        let t = Lang::De.texts();
        let ratings = de();
        let v = view(
            t,
            "r",
            &Filters::default(),
            ALL,
            None,
            None,
            &ratings,
            "mixed",
        );
        let labels: Vec<&str> = v.fsks.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Egal", "FSK 0", "FSK 6", "FSK 12", "FSK 16", "FSK 18"]
        );
        assert!(v.fsks[0].selected);
        assert!(v.rating_foreign.is_none() && !v.ratings_unavailable);
        assert!(!v.mixed_series_hidden);
    }

    #[test]
    fn fields_not_offered_keep_their_value_and_sort_falls_back() {
        let t = Lang::De.texts();
        let stored = Filters {
            year_from: Some(1980),
            genres_in: vec![35],
            sort: Sort::Rating,
            ..Filters::default()
        };
        let shape = Shape {
            release: false,
            sort: false,
            years: false,
            genres: true,
            genres_in: false,
        };
        let genres = vec![(35, "Komödie".to_owned())];
        let f = rd(
            t,
            &form(&[("fgs:r", "1"), ("fyf:r", "1700"), ("fg:r:35", "in")]),
            "r",
            &stored,
            shape,
            Some(&genres),
        );
        // A wanted genre where only excluding is offered is refused.
        assert!(f.is_err());
        let f = rd(t, &form(&[("fyf:r", "1700")]), "r", &stored, shape, None).unwrap();
        assert_eq!(f.year_from, Some(1980));
        assert_eq!(f.genres_in, vec![35]);
        assert_eq!(f.sort, Sort::Source);
    }
}
