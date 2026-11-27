//! Same-origin check for state-changing forms that work without a session
//! (login, setting a password from an invitation), where the CSRF token of
//! the session middleware is not available.

use axum::http::{HeaderMap, header};
use reqwest::Url;

/// `scheme://host[:port]` of a URL, default ports omitted; `None` for URLs
/// without a tuple origin (e.g. `data:`).
fn origin_of(url: &str) -> Option<String> {
    let origin = Url::parse(url).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// Whether a browser request comes from our own pages.
///
/// `Origin` decides when present (`null` and anything unparsable count as
/// foreign); otherwise the origin of `Referer`. Requests with neither are
/// allowed: they do not come from a browser that would carry the victim's
/// cookies into a cross-site form post.
pub fn is_same_origin(headers: &HeaderMap, public_url: &str) -> bool {
    let Some(own) = origin_of(public_url) else {
        tracing::error!("TIVIO_PUBLIC_URL hat keinen gültigen Ursprung");
        return false;
    };
    let presented = if let Some(origin) = headers.get(header::ORIGIN) {
        origin.to_str().ok().and_then(origin_of)
    } else if let Some(referer) = headers.get(header::REFERER) {
        referer.to_str().ok().and_then(origin_of)
    } else {
        return true;
    };
    presented.is_some_and(|presented| presented == own)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    const OWN: &str = "https://tivio.example/";

    #[test]
    fn origin_header_decides() {
        let ok = |origin: &str| is_same_origin(&headers(&[(header::ORIGIN, origin)]), OWN);
        assert!(ok("https://tivio.example"));
        assert!(ok("https://tivio.example:443"));
        assert!(!ok("https://evil.example"));
        assert!(!ok("http://tivio.example"));
        assert!(!ok("https://tivio.example:8443"));
        assert!(!ok("null"));
        assert!(!ok("kaputt"));
        // Origin wins over a matching Referer.
        let both = headers(&[
            (header::ORIGIN, "https://evil.example"),
            (header::REFERER, "https://tivio.example/manage/anmelden"),
        ]);
        assert!(!is_same_origin(&both, OWN));
    }

    #[test]
    fn referer_is_the_fallback() {
        let ok = |referer: &str| is_same_origin(&headers(&[(header::REFERER, referer)]), OWN);
        assert!(ok("https://tivio.example/manage/anmelden"));
        assert!(!ok("https://evil.example/tivio.example"));
        assert!(is_same_origin(&HeaderMap::new(), OWN));
    }

    #[test]
    fn public_url_with_port_and_path() {
        let own = "http://127.0.0.1:8090/tivio";
        let map = headers(&[(header::ORIGIN, "http://127.0.0.1:8090")]);
        assert!(is_same_origin(&map, own));
        assert!(!is_same_origin(&map, "http://127.0.0.1:8091"));
    }
}
