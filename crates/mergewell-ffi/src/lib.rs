//! What the iOS app calls: `mergewell-forge` and `mergewell-git` through
//! UniFFI.
//!
//! Every call here can wait on the network, so Swift makes them off the main
//! thread. Tokens never cross over to Swift, except the one the user pastes.
//! The sync code does, to be shown to another device.

mod app;
mod local;
mod repo;
mod sync;
mod types;

pub use app::{Mergewell, SignIn};
pub use local::{LocalRepo, Transfer};
pub use repo::Repo;
pub use types::*;

uniffi::setup_scaffolding!();
