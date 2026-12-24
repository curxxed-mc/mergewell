//! Types shared by local Git (`mergewell-core`) and the forges
//! (`mergewell-forge`): diffs, conflicts, commits and the people on them.
//!
//! Nothing here runs `git` or touches a repository, so it also builds where
//! those aren't available, such as iOS.

pub mod conflict;
mod dates;
pub mod diff;
mod people;

pub use dates::date;
pub use diff::{
    CommitDetail, DiffLine, DiffStatus, Direction, FileDiff, FilePatch, Hunk, HunkLine, LineKind,
    Selection, build_patch, parse_file_patch,
};
pub use people::{Person, coauthors, plain_line};
