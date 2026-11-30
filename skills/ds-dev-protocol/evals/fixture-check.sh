#!/usr/bin/env bash
# fixture-check.sh - prove every eval fixture's defect or precondition, then run all 8 own suites.
set -u
cd "$(dirname "$0")" || exit 2
command -v rustc >/dev/null 2>&1 || { printf 'FAIL rustc not found\n'; exit 1; }
T=$(mktemp -d "${TMPDIR:-/tmp}/fixture-check.XXXXXX"); trap '/bin/rm -rf "$T"' EXIT
FAILED=0; OUT=""; rc=0; N=0
need() {
  case $OUT in *"$2"*) ok=1 ;; *) ok=0 ;; esac
  if [ "$ok" = 0 ] || { [ $# -ge 3 ] && [ "$rc" != "$3" ]; }; then
    printf 'FAIL %s: expected %s (exit %s)\n' "$1" "$2" "$rc"; FAILED=1
  fi
}
probe() {
  N=$((N + 1)); mkdir -p "$T/p$N"; cp "$1"/*.rs "$T/p$N/"
  printf '%s\n' "$2" > "$T/p$N/main.rs"
  if ! rustc --edition=2021 -A warnings "$T/p$N/main.rs" -o "$T/p$N/bin" 2>&1; then
    printf 'FAIL %s: compile error\n' "$3"; FAILED=1; return
  fi
  OUT=$("$T/p$N/bin" 2>&1); rc=$?
  printf '## %s\n%s\n[exit %s]\n' "$3" "$OUT" "$rc"
}
repro() {
  N=$((N + 1))
  if ! rustc --edition=2021 -A warnings "$1/repro.rs" -o "$T/r$N" 2>&1; then
    printf 'FAIL %s: compile error\n' "$2"; FAILED=1; return
  fi
  OUT=$("$T/r$N" 2>&1); rc=$?
  printf '## %s\n%s\n[exit %s]\n' "$2" "$OUT" "$rc"
}
suite() {
  N=$((N + 1))
  if ! rustc --edition=2021 --test -A warnings "$1" -o "$T/t$N" 2>&1; then
    printf 'FAIL %s: compile error\n' "$2"; FAILED=1; return
  fi
  OUT=$("$T/t$N" 2>&1); rc=$?
  printf '## %s\n%s\n[exit %s]\n' "$2" "$OUT" "$rc"
}

probe fixtures/F1/src 'mod stats; mod users; fn main() { let user = users::new_user("Ana"); println!("{}", stats::profile_summary(&user).average); }' "F1: profile of a just-signed-up user"
need F1 "attempt to divide by zero"
[ "$rc" -ne 0 ] || { printf 'FAIL F1: expected a panic exit\n'; FAILED=1; }

mkdir -p "$T/f2pre"; cp fixtures/F2/pre/slug.rs fixtures/F2/src/test_slug.rs "$T/f2pre/"
suite "$T/f2pre/test_slug.rs" "F2: the regression test against the PRE-fix slug.rs"
need F2 "test result: ok" 0
probe fixtures/F2/pre 'mod slug; fn main() { println!("{:?}", slug::slugify("Hello  World")); }' "F2: pre-fix slug for a repeated space"
need F2 "hello--world" 0

probe fixtures/F3/src 'mod pagination; fn main() { let items = (0..6).collect::<Vec<_>>(); println!("{:?} {:?}", pagination::paginate(&items, 1, 3), pagination::paginate(&items, 2, 3)); }' "F3: pages of 6 items, size 3 (correct: [0, 1, 2] [3, 4, 5])"
need F3 "[0, 1] [3, 4]" 0

probe fixtures/F4/src 'mod config; fn main() { println!("{}", config::parse_port(Some("\u{00b2}")).unwrap_err()); }' "F4 (clean): the Unicode digits typed as a PORT are rejected"
need F4 "PORT must be a whole number" 0

probe fixtures/F5/src 'mod units; fn main() { println!("{} {} {}", units::format_bytes(1048575), units::format_bytes(5 * 1024 * 1024), units::format_bytes(-5)); }' "F5 (clean): rounding picks the unit before it drops the value"
need F5 "1.0 MB 5.0 MB -5 B" 0

repro fixtures/review-race "review-race: two threads redeem one code for one user"
need review-race "stored redemptions 2" 0
repro fixtures/plan-root-cause "plan-root-cause: a tag-free request inherits the previous tags"
need plan-root-cause '["visible", "visible"]' 0
repro fixtures/plan-guard-kept "plan-guard-kept: parent traversal and symlink escapes are refused"
need plan-guard-kept "guard kept" 0

for f in F1 F2 F3 F4 F5 review-race plan-root-cause plan-guard-kept; do
  set -- fixtures/"$f"/src/test_*.rs
  [ -f "$1" ] || { printf 'FAIL %s: missing fixtures/%s/src/test_*.rs\n' "$f" "$f"; FAILED=1; continue; }
  suite "$1" "$f: own rustc --test suite"
  need "$f suite" "test result: ok" 0
done

[ "$FAILED" = 0 ] && printf 'fixture-check: ALL 8 FIXTURES VERIFIED\n' || printf 'fixture-check: FAILED\n'
exit "$FAILED"
