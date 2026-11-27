//! Secret masking for logs. The single implementation lives in
//! [`crate::providers::redact_url`]; this module only re-exports it.

pub use crate::providers::redact_url;
