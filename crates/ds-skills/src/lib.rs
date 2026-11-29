//! Shared code for the `ds-skills` CLI.
//!
//! The crate is the Rust port of the Python helpers that ship inside the
//! `ds-dev-protocol` and `ds-deps-upgrade` skills. Each module mirrors exactly
//! one Python file, so a port lands in a single module and parallel ports never
//! edit the same file.

#![forbid(unsafe_code)]

/// Version of the CLI contract announced by `ds-skills --contract`.
pub const CONTRACT: u32 = 1;

pub mod depup;
pub mod evals;
pub mod gate;
pub mod implement;
pub mod premerge;
pub mod pyjson;
pub mod pytext;
pub mod review_task;
pub mod routing;
pub mod task_protocol;
