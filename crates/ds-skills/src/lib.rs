//! Shared code for the `ds-skills` CLI.
//!
//! The crate is the Rust port of the Python helpers that ship inside the
//! `ds-dev-protocol` and `ds-deps-upgrade` skills. Each module mirrors exactly
//! one Python file, so a port lands in a single module and parallel ports never
//! edit the same file.

#![forbid(unsafe_code)]

/// Version of the CLI contract announced by `ds-skills --contract`.
///
/// Bumped to 8 when `gate` gained `--from-child`, `dispatch-args`,
/// `build-packet` (`-U8`/`-U3`, `--delta`, security omission) and legacy/new
/// packet verification. Bumped to 7 when `implement plan` gained a third
/// positional `TIER` argument
/// and `gate`/`premerge` enforce the Round 3+ reactive rule, the Low-tier
/// `brief-low.json` starting plan and the Conductor-verified `polish-nits`
/// carry: a contract-6 binary silently ignores the extra argument and accepts
/// the old round/carry rules. Bumped to 6 when `routing.json` gained ordered
/// multi-tier gate chains and `gate-tsv`/`conductor-tsv` emit one line per
/// active tier and `effort` takes an optional route argument: a contract-5
/// binary silently ignores the route and misreads the chain. Bumped to 5 when
/// `implement reap` gained `--pgid` and `--sentinel`: a contract-4 binary
/// silently ignores both flags and would miss a child that left the worktree
/// or detached its process group. Bumped to 4 when the trigger alias was
/// removed: `gate packet-effort` now takes five positional arguments and
/// `gate effort-check` eight. The shell runners refuse anything older, because
/// a contract-3 binary still expects the extra TRIGGER argument and would fail
/// with a usage or positional-shift error instead of a clean contract refusal.
pub const CONTRACT: u32 = 8;

pub mod conductor;
pub mod cooldown;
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
