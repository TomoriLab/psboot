//! An OCI image's layers into one squashfs: their tars (gzip, zstd or plain) read top layer first, whiteouts and
//! all, and written as an LZ4 squashfs 4.0 as the files come. The bootc plugin builds it in memory; psboot-install
//! writes it beside a stored image for psboot to try it live.
#![cfg_attr(not(test), no_std)]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod blob;
pub mod layer;
pub mod lz4;
pub mod squashfs;
