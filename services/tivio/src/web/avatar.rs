//! A profile's avatar as the pages draw it: the initial on the profile
//! colour, and on top the chosen image (catalog figure or own URL) when
//! there is one. If the image does not load, the initial stays visible.

use askama::Template;

use crate::avatars::Catalog;

/// What a page needs to draw a profile's avatar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Avatar {
    /// Always a valid `#RRGGBB`.
    pub color: String,
    pub initial: String,
    /// Same-origin catalog path or an own `https://` URL.
    pub image: Option<String>,
}

#[derive(Template)]
#[template(
    ext = "html",
    source = r##"<span class="avatar-frame {{ size }}"><svg viewBox="0 0 40 40" aria-hidden="true"><circle cx="20" cy="20" r="20" fill="{{ avatar.color }}"/><text x="20" y="20" dy="0.35em" text-anchor="middle" fill="#fff" font-size="{{ font_size }}" font-weight="600">{{ avatar.initial }}</text></svg>{% if let Some(src) = avatar.image %}<img src="{{ src }}" alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer">{% endif %}</span>"##
)]
struct AvatarHtml<'a> {
    avatar: &'a Avatar,
    size: &'a str,
    font_size: u8,
}

/// First letter of a display name, upper case.
pub fn initial(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

impl Avatar {
    /// The avatar of a profile named `name` (display name) in `color`, with
    /// the stored avatar fields resolved against `catalog`.
    pub fn new(
        name: &str,
        color: &str,
        avatar_id: Option<&str>,
        avatar_url: Option<&str>,
        catalog: &Catalog,
    ) -> Avatar {
        Avatar {
            color: crate::avatars::parse_hex_color(color)
                .unwrap_or_else(|| crate::db::DEFAULT_AVATAR_COLOR.to_owned()),
            initial: initial(name),
            image: catalog.image_for(avatar_id, avatar_url),
        }
    }

    /// Trusted HTML (values escaped) for a size class: `avatar-xs`,
    /// `avatar-sm`, `avatar` or `avatar-lg`.
    pub fn html(&self, size: &str) -> String {
        let font_size = match size {
            "avatar-xs" => 18,
            "avatar-sm" => 15,
            _ => 16,
        };
        super::layout::render(&AvatarHtml {
            avatar: self,
            size,
            font_size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::avatars::CatalogEntry;

    #[test]
    fn image_is_drawn_over_the_initial_and_escaped() {
        let catalog = Catalog::from_entries(vec![CatalogEntry {
            id: "avatar_linear_woman_teal".to_owned(),
            display_name: "Lin".to_owned(),
            storage_path: "lin.png".to_owned(),
            category: None,
            bg_color: None,
        }]);
        let plain = Avatar::new("lea", "#ff8800", None, None, &catalog);
        assert_eq!(plain.initial, "L");
        assert_eq!(plain.color, "#FF8800");
        let html = plain.html("avatar-sm");
        assert!(html.contains(r##"fill="#FF8800""##), "{html}");
        assert!(!html.contains("<img"), "{html}");

        let figure = Avatar::new(
            "Lea",
            "kaputt",
            Some("avatar_linear_woman_teal"),
            None,
            &catalog,
        );
        assert_eq!(figure.color, crate::db::DEFAULT_AVATAR_COLOR);
        assert!(
            figure
                .html("avatar")
                .contains(r#"<img src="/storage/v1/object/public/avatars/lin.png""#)
        );

        let own = Avatar::new(
            "<b>",
            "#000000",
            None,
            Some("https://x.example/a.png?a=1&b=\"2\""),
            &catalog,
        );
        let html = own.html("avatar-xs");
        assert!(html.contains(">&#60;</text>"), "{html}");
        assert!(html.contains("a=1&#38;b=&#34;2&#34;"), "{html}");
        assert!(!html.contains(" style="), "{html}");
    }
}
