//! OS images as psboot's installers and plugins know them, as bytes and text only: bootc's files in one, the image
//! catalog (https://images.psboot.dev/catalog.json), OCI manifests and image layouts, the image store on a drive
//! (`psboot/images/`) and an image's live files in it, what a registry is asked, and the installer's settings. No
//! I/O, so that psboot's plugins, its installer and psboot-ps5's payload read them the same.
#![no_std]
extern crate alloc;

pub mod bootc;
pub mod catalog;
pub mod live;
pub mod oci;
pub mod registry;
pub mod settings;
pub mod store;
