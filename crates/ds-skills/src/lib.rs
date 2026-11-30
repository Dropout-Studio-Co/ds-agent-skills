//! Shared code for the `ds-skills` CLI.
//!
//! The crate is the Rust port of the Python helpers that ship inside the
//! `ds-dev-protocol` and `ds-deps-upgrade` skills. Each module mirrors exactly
//! one Python file, so a port lands in a single module and parallel ports never
//! edit the same file.

#![forbid(unsafe_code)]

/// Version of the CLI contract announced by `ds-skills --contract`.
///
/// Bumped to 3 with `gate packet-effort` and `gate effort-check`: the shell
/// runners refuse anything older, because a contract-2 binary has no such
/// subcommand and would fail with an unrecognized-argument error instead of the
/// fail-closed Effort: header check.
pub const CONTRACT: u32 = 3;

pub mod depup;
pub mod evals;
pub mod gate;
pub mod implement;
pub mod premerge;
pub mod pyargparse;
pub mod pyjson;
pub mod pytext;
pub mod review_task;
pub mod routing;
pub mod task_protocol;
pub mod wordtable;
