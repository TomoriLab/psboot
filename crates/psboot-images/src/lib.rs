//! OS images as psboot's installers and plugins know them, as bytes and text only: the image catalog
//! (https://images.psboot.dev/catalog.json), OCI manifests and image layouts, the image store on a drive
//! (`psboot/images/`), and what a registry is asked. No I/O, so that psboot's plugins, psboot-ps5's installer and
//! its payload read them the same.
#![no_std]
extern crate alloc;

pub mod catalog;
pub mod oci;
pub mod registry;
pub mod store;
