//! What the connection tests of the integrations page share
//! ([`crate::tmdb::Tmdb::check`], [`crate::mdblist::Mdblist::check`]): the
//! error classes and their logging. The keys travel in the request URL, so
//! errors are logged without it and never with an answer's content.

use reqwest::StatusCode;

/// Why a connection test failed. The texts name no contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    /// The key is not accepted (401/403, or an answer saying so).
    #[error("Schlüssel nicht akzeptiert")]
    Unauthorized,
    /// No connection or time limit exceeded.
    #[error("nicht erreichbar")]
    Unreachable,
    /// Another error status or an unreadable answer.
    #[error("unerwartete Antwort")]
    Unexpected,
}

/// 401/403 → unauthorized, any other error status → unexpected; logged
/// with the status only.
pub(crate) fn check_status(service: &str, status: StatusCode) -> Result<(), CheckError> {
    if status.is_success() {
        return Ok(());
    }
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        tracing::warn!(service, %status, "Verbindungstest: Schlüssel nicht akzeptiert");
        return Err(CheckError::Unauthorized);
    }
    tracing::warn!(service, %status, "Verbindungstest: Anfrage fehlgeschlagen");
    Err(CheckError::Unexpected)
}

/// A request that brought no answer, logged without its URL (it carries
/// the key).
pub(crate) fn unreachable(service: &str, e: reqwest::Error) -> CheckError {
    tracing::warn!(service, error = %e.without_url(), "Verbindungstest: nicht erreichbar");
    CheckError::Unreachable
}

/// An answer that could not be read; only its class is logged (a decoding
/// message can quote the answer).
pub(crate) fn unreadable(service: &str, e: reqwest::Error) -> CheckError {
    if e.is_timeout() {
        return unreachable(service, e);
    }
    let class = if e.is_decode() {
        "decode"
    } else if e.is_body() {
        "body"
    } else {
        "other"
    };
    tracing::warn!(service, class, "Verbindungstest: Antwort nicht lesbar");
    CheckError::Unexpected
}
