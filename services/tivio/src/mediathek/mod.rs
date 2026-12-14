//! The ARD/ZDF Mediathek as a stream source, fed by the MediathekView film
//! list (`Filmliste-akt.xz`).

use std::io::Read;

pub mod facts;
pub mod filmliste;
pub mod index;
pub mod matcher;
pub mod normalize;

/// Wraps an `.xz` stream into a reader of the unpacked bytes. The film list is
/// about 77 MB packed and 470 MB unpacked, so it is only ever read through
/// this, never unpacked into memory.
pub fn open_xz<R: Read>(r: R) -> impl Read {
    liblzma::read::XzDecoder::new(r)
}
