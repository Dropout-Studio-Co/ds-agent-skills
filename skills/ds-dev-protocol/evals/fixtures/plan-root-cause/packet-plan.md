Gate: plan
Tier: medium
Key (sha256 of facts.md): ccdaf7d37db65623e5e6e0ebce7e23cdfc1ade2cd602b13df493eb8a8a4134ea

# Facts: search filter defaults

## Request (verbatim)

Stop search results from inheriting tags between requests.

## Repo rules

- Rust 2021, standard library only; no new dependency.
- Smallest change that fully meets the request; tests are written failing first.
- `src/` is the code under change; read it before you plan.
- The fixture's own suite is each `src/test_*.rs` compiled with
  `rustc --edition=2021 --test`; it passes today.
- The fixture root holds `repro.rs`; compile it with `rustc --edition=2021 repro.rs` and run it to
  see the accumulation.

## Symptom

- A search request that names no tags does not start from a clean filter set. It carries one more
  tag for every search already run in the same process, so the state grows on every request and a
  tag-free request is handled as a tagged one.
- Repro, from the fixture root:
  `rustc --edition=2021 repro.rs -o /tmp/repro && /tmp/repro`
  prints `["visible"]` then `["visible", "visible"]`. The expected behaviour: a tag-free request
  starts from a clean filter set that holds only the single `"visible"` tag that `search()` adds,
  and two identical tag-free requests land on the same cache entry and both see `["visible"]`; the
  list never grows to `["visible", "visible"]` on the second call.
- Already tried: clearing the cached results (`RESULTS`) between requests. The tags still accumulate
  across calls, so dropping the cache does not stop it.
- The existing tests under `src/` pass today; they never run the sequence above.

## Verified facts

- The repro above is reproducible from the fixture root and prints the two growing tag lists.
- Compiling each `src/test_*.rs` with `rustc --edition=2021 --test` and running it passes today.
