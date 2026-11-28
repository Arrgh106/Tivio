//! Sealing of stored credentials (AES-256-GCM) and add-on keys.
//!
//! AAD conventions bind a ciphertext to the row it belongs to:
//! `source:{id}`, `access:{id}`, `session`. Accesses taken over by migration
//! 14 keep the AAD they were sealed with (`source_accesses.legacy_aad`:
//! `source:{id}` or `profile_source:{source_id}:{user_id}:{profile_index}`)
//! until they are overwritten.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

const NONCE_LEN: usize = 12;

#[derive(Debug, thiserror::Error)]
#[error("Entschlüsselung fehlgeschlagen")]
pub struct CryptoError;

/// Encrypts `plain`; the result is the 12-byte random nonce followed by the ciphertext.
pub fn seal(key: &[u8; 32], aad: &str, plain: &[u8]) -> Vec<u8> {
    let nonce: [u8; NONCE_LEN] = rand::random();
    let ciphertext = Aes256Gcm::new(key.into())
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: aad.as_bytes(),
            },
        )
        .expect("AES-GCM encryption only fails for oversized input");
    let mut sealed = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    sealed
}

/// Reverses [`seal`]; fails on a wrong key, wrong AAD or tampered data.
pub fn open(key: &[u8; 32], aad: &str, sealed: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < NONCE_LEN {
        return Err(CryptoError);
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    Aes256Gcm::new(key.into())
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError)
}

/// A new add-on key (43 characters base64url, 256 bit) and its SHA-256 hex hash.
pub fn new_addon_key() -> (String, String) {
    let key = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let hash = hash_addon_key(&key);
    (key, hash)
}

/// SHA-256 hex of an add-on key, as stored in `profile_addon_keys.key_hash`.
pub fn hash_addon_key(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}
