# tests/ds-skills-env.sh - build the ds-skills binary once and source its resolver (sourced by each *-smoke.sh).
# DS_SKILLS_BIN is exported so smoke.sh's sub-suites reuse the same build instead of rebuilding.
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup} CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
CRATE=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)/crates/ds-skills
if [ -z "${DS_SKILLS_BIN:-}" ]; then
  # An explicit --target keeps the binary at a known path even when the
  # environment sets CARGO_BUILD_TARGET or a config sets build.target.
  HOST=$(rustc -vV | sed -n 's/^host: //p')
  cargo build -q --release --locked --target "$HOST" --target-dir "$CRATE/target" --manifest-path "$CRATE/Cargo.toml" >&2 || { printf 'ds-skills build failed\n' >&2; exit 1; }
  export DS_SKILLS_BIN=$CRATE/target/$HOST/release/ds-skills
fi
. "$(dirname "${BASH_SOURCE[0]}")/../scripts/ds-skills.sh"
