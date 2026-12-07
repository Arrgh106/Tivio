//! The filter fields of a row's or folder's card (template
//! `admin_home_filters.html`): reading them from a form and showing them.
//!
//! Field names carry the card's key (a row id or a folder id): `ff:<k>`
//! marks that the form carries the filters, then `frel:<k>` (release),
//! `fmr:<k>` (lowest rating), `fmv:<k>` (fewest votes), `fyf:<k>`/`fyt:<k>`
//! (years), `flang:<k>`, `fg:<k>:<genre>` (`in`, `out` or empty; only when
//! `fgs:<k>` says the genre list was shown), `ffsk:<k>`, `fso:<k>` (order),
//! `fnp:<k>` (hide titles without poster) and `flim:<k>` (most titles).
//!
//! What a card offers depends on its source ([`Shape`]): the order only for
//! TMDB discover queries, the release only where movies are shown, years
//! and genres not in a folder's TMDB rule's filters (the rule's own genre
//! row offers wanted and excluded genres).
//! A field a card does not offer keeps its stored value.

use super::form_value;
use crate::home_source::{FSK_VALUES, FilterError, Filters, ReleaseStatus, Sort};
use crate::i18n::Texts;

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
    pub fsks: Vec<Choice>,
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
/// shown (`None`: not shown, the stored genres stay). `Err` is the message.
pub(crate) fn read(
    t: &'static Texts,
    form: &[(String, String)],
    key: &str,
    stored: &Filters,
    shape: Shape,
    genres: Option<&[(u32, String)]>,
) -> Result<Filters, &'static str> {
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
    f.max_fsk = match text("ffsk") {
        "" => None,
        v => Some(
            v.parse::<u8>()
                .ok()
                .filter(|v| FSK_VALUES.contains(v))
                .ok_or(t.home_filter_err_fsk)?,
        ),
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

/// A short summary of `f` for a card's head.
pub(crate) fn summary(t: &'static Texts, f: &Filters) -> String {
    let mut parts: Vec<String> = Vec::new();
    match f.release {
        ReleaseStatus::Any => {}
        ReleaseStatus::Released => parts.push(t.home_rel_released.to_owned()),
        ReleaseStatus::ReleasedOrCinema => parts.push(t.home_rel_released_or_cinema.to_owned()),
        ReleaseStatus::CinemaOnly => parts.push(t.home_rel_cinema_only.to_owned()),
    }
    if let Some(fsk) = f.max_fsk {
        parts.push(t.home_sum_fsk.replace("{n}", &fsk.to_string()));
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
/// form (`submitted`), else `stored`.
pub(crate) fn view(
    t: &'static Texts,
    key: &str,
    stored: &Filters,
    shape: Shape,
    genres: Option<&[(u32, String)]>,
    submitted: Option<&[(String, String)]>,
) -> FilterView {
    let form = submitted.filter(|f| super::form_has(f, &format!("ff:{key}")));
    let shown = |name: &str, stored: String| match form {
        Some(f) => form_value(f, &format!("{name}:{key}"))
            .unwrap_or_default()
            .to_owned(),
        None => stored,
    };
    let opt = |v: Option<String>| v.unwrap_or_default();
    let release = shown("frel", release_value(stored.release).to_owned());
    let fsk = shown("ffsk", opt(stored.max_fsk.map(|f| f.to_string())));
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
    let mut fsk_list: Vec<(&'static str, &'static str)> = vec![("", t.home_fsk_any)];
    fsk_list.extend([
        ("0", "FSK 0"),
        ("6", "FSK 6"),
        ("12", "FSK 12"),
        ("16", "FSK 16"),
        ("18", "FSK 18"),
    ]);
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
        fsks: choices(&fsk_list, &fsk),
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
        summary: summary(t, stored),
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
        let f = read(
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
                "genres_in": [35], "genres_out": [27], "max_fsk": 12,
                "sort": "rating", "hide_without_poster": true, "limit": 50
            })
        );
        // Empty fields are no filter at all (genres only when they were shown).
        let none = read(
            t,
            &form(&[("ff:r", "1"), ("fgs:r", "1")]),
            "r",
            &f,
            ALL,
            Some(&genres),
        )
        .unwrap();
        assert!(none.is_empty(), "{none:?}");
        let kept = read(t, &form(&[("ff:r", "1")]), "r", &f, ALL, Some(&genres)).unwrap();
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
            let got = read(
                t,
                &form(&[(field, value)]),
                "r",
                &Filters::default(),
                ALL,
                None,
            );
            assert_eq!(got.unwrap_err(), message, "{field}={value}");
        }
        let got = read(
            t,
            &form(&[("fyf:r", "2000"), ("fyt:r", "1990")]),
            "r",
            &Filters::default(),
            ALL,
            None,
        );
        assert_eq!(got.unwrap_err(), t.home_filter_err_year_order);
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
        let f = read(
            t,
            &form(&[("fgs:r", "1"), ("fyf:r", "1700"), ("fg:r:35", "in")]),
            "r",
            &stored,
            shape,
            Some(&genres),
        );
        // A wanted genre where only excluding is offered is refused.
        assert!(f.is_err());
        let f = read(t, &form(&[("fyf:r", "1700")]), "r", &stored, shape, None).unwrap();
        assert_eq!(f.year_from, Some(1980));
        assert_eq!(f.genres_in, vec![35]);
        assert_eq!(f.sort, Sort::Source);
    }
}
