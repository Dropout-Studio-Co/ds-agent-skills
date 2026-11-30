# ds-skills.sh - resolve the ds-skills binary for the ds-dev-protocol runners (sourced, never executed).
# ds-skills is the Rust port of the Python helpers; every query is
# `ds_skills routing|gate|implement|premerge --skill-dir "$SKILL" <cmd> [args]`.
# The function is self-contained so `export -f ds_skills` works in a sub-shell.
# CONTRACT 2 added the gate/implement/premerge helpers and the fail-closed reaper; a
# contract-1 binary has no such subcommand (and its reaper fails open), so refuse it.
unset _DS_SKILLS_CONTRACT_OK
ds_skills() {
  local bin version
  if [ -n "${DS_SKILLS_BIN:-}" ]; then bin=$DS_SKILLS_BIN
  elif bin=$(command -v ds-skills 2>/dev/null); then :
  else bin=${HOME:-/nonexistent}/.cargo/bin/ds-skills; fi
  if [ ! -x "$bin" ]; then
    printf 'ds-skills missing or older than contract 2: run cargo install --locked --path crates/ds-skills from the ds-agent-skills checkout\n' >&2
    exit 127
  fi
  if [ "${_DS_SKILLS_CONTRACT_OK:-}" != 1 ]; then
    version=$("$bin" --contract 2>/dev/null) || version=""
    case $version in ''|*[!0-9]*) version=0 ;; esac
    if [ "$version" -lt 2 ]; then
      printf 'ds-skills missing or older than contract 2: run cargo install --locked --path crates/ds-skills from the ds-agent-skills checkout\n' >&2
      exit 127
    fi
    _DS_SKILLS_CONTRACT_OK=1
  fi
  "$bin" "$@"
}
