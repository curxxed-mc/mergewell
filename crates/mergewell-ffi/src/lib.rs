//! What the iOS app calls: `mergewell-forge` through UniFFI.
//!
//! Every call here can wait on the network, so Swift makes them off the main
//! thread. Tokens never cross over to Swift, except the one the user pastes.

mod app;
mod repo;
mod types;

pub use app::{Mergewell, SignIn};
pub use repo::Repo;
pub use types::*;

uniffi::setup_scaffolding!();
