//! The file formats psboot reads and writes, as bytes and text only: Boot Loader Specification entries, newc
//! cpio, PE headers and ostree origins. No I/O and no dependencies, so that a program for another system
//! (psboot-ps5's payload) reads them as psboot does.
pub mod bls;
pub mod cpio;
pub mod origin;
pub mod pe;
