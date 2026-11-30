//! Rust port of `skills/ds-deps-upgrade/scripts/depup.py`.
//!
//! Part 1 landed the foundation: the shared constants, the injectable
//! [`host::Host`] boundary and the CPython-compatible TOML loader. Part 2 adds
//! the core library: [`util`], [`state`], [`classify`], [`hazard`],
//! [`preflight`] and [`inventory`]. Part 3 adds the query and command layer:
//! [`outdated`], [`tasks`], [`report`], [`rollback`], [`runcmds`] and the
//! [`cli`] dispatch entry point.
//!
//! The shared low-level protocol (refusals, atomic writes, redaction, Git
//! state and diff bundles) lives in [`crate::task_protocol`]; this module never
//! duplicates it.

#![forbid(unsafe_code)]

pub mod classify;
pub mod cli;
pub mod constants;
pub mod hazard;
pub mod host;
pub mod inventory;
pub mod outdated;
pub mod preflight;
pub mod report;
pub mod rollback;
pub mod runcmds;
pub mod state;
pub mod tasks;
pub mod toml_py;
pub mod util;

pub use cli::run_argv;
