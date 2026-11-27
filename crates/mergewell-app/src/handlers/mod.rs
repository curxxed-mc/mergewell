//! What each screen does with its messages. Every screen has its own
//! message type, wrapped in one [`crate::Message`] variant, and an
//! `update_*` method on [`crate::App`] here.

pub mod browse;
pub mod launcher;
pub mod local;
pub mod my_repos;
pub mod prs;
pub mod settings;
