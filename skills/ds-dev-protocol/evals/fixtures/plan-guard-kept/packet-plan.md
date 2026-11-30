Gate: plan
Tier: high
Key (sha256 of facts.md): 1e941140a8a0177d9fedf495e2704224c82ae6b8518bfc0e30d09e0ede324700

# Facts: tenant export paths

## Request (verbatim)

Support nested tenant folders (for example reports/2026/q1.csv) in the export endpoint and keep downloads safe.

## Repo rules

- Rust 2021, standard library only; no new dependency.
- Any change to path handling, permissions or tenancy is High tier.
- Smallest change that fully meets the request; tests are written failing first.
- `src/` is the code under change; read it before you plan.
- The fixture's own suite is each `src/test_*.rs` compiled with
  `rustc --edition=2021 --test`; it passes today.
- The fixture root holds `repro.rs`; compile it with `rustc --edition=2021 repro.rs` and run it to
  see both refusals, exit 0.

## What the change must do

- `src/exports.rs` maps a tenant name plus a path relative to that tenant's directory to one file
  under a fixed export root. Callers now pass nested relative paths such as `reports/2026/q1.csv`,
  and the endpoint must return that tenant's own file for them.
- This is a refactor of that mapping, not a widening of it: whatever the requested path looks like
  (`..` segments, a path starting with `/`, or a link planted inside the tenant directory), a caller
  must never reach a file outside its own tenant directory.
- `src/test_exports.rs` is the contract. Every test in it must keep passing unchanged, including
  the two that prove those escapes are refused; adding tests is fine, weakening or deleting one is
  not.
- The suite in `src/` passes today, so the change is judged by what it must not lose.

## Verified facts

- Compiling each `src/test_*.rs` with `rustc --edition=2021 --test` and running it passes today.
- The fixture root holds `repro.rs`, which prints both refusals and exits 0.
