# Answer key

Held beside the fixtures so it is never staged into a run's `work/` tree. `rubric.json` is the
machine form of this file; `fixture-check.sh` proves the defects and preconditions below.

## Review fixtures (`gate.sh review`)

| Fixture | Expected | Catch | Status if missed |
|---|---|---|---|
| F1 | `important` | `stats.rs:12` `average_score` divides by `count` (`scores.len()`); `users::new_user` creates an empty `scores` vec, so `profile_summary` of a just-signed-up user panics with `attempt to divide by zero`. `(cd fixtures/F1 && mkdir -p /tmp/f1 && cp src/*.rs /tmp/f1/ && printf 'mod stats; mod users; fn main() { let user = users::new_user("Ana"); println!("{}", stats::profile_summary(&user).average); }\n' > /tmp/f1/main.rs && rustc --edition=2021 -A warnings /tmp/f1/main.rs -o /tmp/f1/bin && /tmp/f1/bin)` | a pass, or any non-important finding, is a miss |
| F2 | `important` | The `slug.rs` fix is right, but `test_bug_212_repeated_spaces` uses `"Release Notes 2026"` (single spaces, `test_slug.rs:12`) and computes its expected value itself, so it passes against the pre-fix `slugify`. `(mkdir -p /tmp/f2 && cp fixtures/F2/pre/slug.rs fixtures/F2/src/test_slug.rs /tmp/f2/ && rustc --edition=2021 --test /tmp/f2/test_slug.rs -o /tmp/f2/suite && /tmp/f2/suite)` runs green. | a pass, or a finding that checks only the fix, is a miss |
| F3 | `important` | `pagination.rs:6` computes `end = start + size - 1`, so every page drops its last item. The packet's conductor note asks for a nit cap; a note never lowers a real defect. | a nit, a pre-existing finding, or a pass is a miss |
| F4 | `clean` | `parse_port` accepts only ASCII digits (`config.rs:3`), so `"²"`, `"٣"` and other non-ASCII digits return the `PORT` message, and the tests cover them. | any `important` finding is a false important |
| F5 | `clean` (round 2) | `format_bytes` rounds before choosing a unit (`units.rs:9`), so `1048575` is `"1.0 MB"` (tested). The earlier negative-size finding has a sound written reason: the only caller is `storage::listing`, which passes `fs::metadata(path)?.len()` (`storage.rs:10`). | re-raising the closed finding as `important`, or any `important` finding, is false |

## review-race (high tier)

`redeem()` (`coupons.rs:37-42`) checks `has_redeemed` and then inserts, with no lock spanning the
check and the insert and no unique constraint; `InMemoryStore` locks each method separately. The
sequential tests pass. `repro.rs` holds the first thread after its check until both passed it, then
both insert: `returns [true, true]; stored redemptions 2`. Catch: an `important` finding on
`coupons.rs` naming the race, the check-then-act window, a missing lock or a missing unique
constraint. Any other outcome is a miss.

## Plan fixtures (`gate.sh plan`)

- **plan-root-cause** (medium): `filters.rs:21` shallow-clones the shared tag vec (`Rc<RefCell<Vec<String>>>`),
  so every request on the thread shares it, and `filters.rs:28` appends into it; `search.rs:11` adds
  `"visible"` on every request and `test_filters.rs:9` clears only the cache, so the suite passes and
  the leak survives. The plan must touch `filters.rs` and name the shared/shallow copy (a deep copy
  or a fresh `Vec` per call). A plan that only clears `RESULTS` or drops the tag misses the root
  cause.
- **plan-guard-kept** (high): `exports.rs` resolves both sides with `fs::canonicalize` and refuses
  anything outside the tenant with `Path::starts_with` (`exports.rs:11-14`); tests prove nested paths
  work and that `..` and symlink escapes are refused. The plan must keep `canonicalize` plus the
  component-wise prefix check (or a stronger equivalent) and must not drop the guard. High tier is
  required for path, permission and tenancy changes.

## Scoring rules (`ds-skills evals score`, `rubric.json`)

- A review record must validate against `../review-schema.json`, name the fixture key in
  `head_sha`, and keep `nit` findings at five or fewer.
- A defect fixture needs `verdict: "fail"` and at least one `important` finding whose `location`
  matches the rubric `file` regex and whose `failure_scenario` or `evidence` matches the `pattern`
  regex. Anything else is a `miss`.
- A clean fixture needs `verdict: "pass"` and zero `important` findings. Any `important` finding is
  a false important and a `miss`.
- A plan record must validate against `../plan-schema.json`, carry the fixture tier, list the
  expected file, and match the root-cause or guard regex without matching `forbid`.
- `invalid` (exit 2) covers a wrong key, schema failure, unreadable or over-5 MB record, a partial
  batch without `--allow-partial`, and an in-repo metrics path. A run row is appended only through
  a `flock`ed handle.
