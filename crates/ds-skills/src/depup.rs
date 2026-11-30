//! Rust port of `skills/ds-deps-upgrade/scripts/depup.py`.
//!
//! Part 1 lands the foundation only: the shared constants, the injectable
//! [`host::Host`] boundary and the CPython-compatible TOML loader. The CLI
//! subcommand and the remaining modules arrive in later parts.
//!
//! The shared low-level protocol (refusals, atomic writes, redaction, Git
//! state and diff bundles) lives in [`crate::task_protocol`]; this module never
//! duplicates it.

#![forbid(unsafe_code)]

pub mod constants;
pub mod host;
pub mod toml_py;
