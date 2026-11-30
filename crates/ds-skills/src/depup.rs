//! Rust port of `skills/ds-deps-upgrade/scripts/depup.py`.
//!
//! Part 1 landed the foundation: the shared constants, the injectable
//! [`host::Host`] boundary and the CPython-compatible TOML loader. Part 2 adds
//! the core library: [`util`], [`state`], [`classify`], [`hazard`],
//! [`preflight`] and [`inventory`]. The CLI subcommand arrives in a later part.
//!
//! The shared low-level protocol (refusals, atomic writes, redaction, Git
//! state and diff bundles) lives in [`crate::task_protocol`]; this module never
//! duplicates it.

#![forbid(unsafe_code)]

pub mod classify;
pub mod constants;
pub mod hazard;
pub mod host;
pub mod inventory;
pub mod preflight;
pub mod state;
pub mod toml_py;
pub mod util;
