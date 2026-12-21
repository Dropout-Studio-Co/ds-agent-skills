# ds-skills.sh - resolve the ds-skills binary for the ds-dev-protocol runners (sourced, never executed).
# ds-skills is the Rust port of the Python helpers; every query is
# `ds_skills routing|gate|implement|premerge --skill-dir "$SKILL" <cmd> [args]`.
# The function is self-contained so `export -f ds_skills` works in a sub-shell.
# CONTRACT 8 added `gate.sh --from-child`, `gate dispatch-args`, `gate
# build-packet` with -U8/-U3 context selection, --delta/--delta-from prior
# findings and security boilerplate omission, so every older binary is refused
# here. The contract check is
# cached per resolved binary identity (path, device, inode, mtime, size): a path
# switch or an in-place replacement re-checks, and a failing `stat` disables the
# cache so the binary is always re-checked.
unset _DS_SKILLS_CONTRACT_OK _DS_SKILLS_CONTRACT_KEY
ds_skills() {
  local bin version id key sbin
  if [ -n "${DS_SKILLS_BIN:-}" ]; then bin=$DS_SKILLS_BIN
  elif bin=$(command -v ds-skills 2>/dev/null); then :
  else bin=${HOME:-/nonexistent}/.cargo/bin/ds-skills; fi
  if [ ! -x "$bin" ] || [ -d "$bin" ]; then
    printf 'ds-skills missing or older than contract 8: run cargo install --locked --path crates/ds-skills from the ds-agent-skills checkout\n' >&2
    exit 127
  fi
  if [ -x /usr/bin/stat ]; then sbin=/usr/bin/stat; elif [ -x /bin/stat ]; then sbin=/bin/stat; else sbin=stat; fi
  id=$("$sbin" -L -c '%d:%i:%Y:%s' "$bin" 2>/dev/null || "$sbin" -L -f '%d:%i:%m:%z' "$bin" 2>/dev/null) || id=""
  case $id in ''|*[!0-9:]*) id="" ;; esac
  if [ -n "$id" ]; then key="$bin|$id"; else key=""; fi
  if [ -z "$key" ] || [ "${_DS_SKILLS_CONTRACT_KEY:-}" != "$key" ]; then
    version=$("$bin" --contract 2>/dev/null) || version=""
    case $version in ''|*[!0-9]*) version=0 ;; esac
    if [ "$version" -lt 8 ]; then
      printf 'ds-skills missing or older than contract 8: run cargo install --locked --path crates/ds-skills from the ds-agent-skills checkout\n' >&2
      exit 127
    fi
    if [ -n "$key" ]; then _DS_SKILLS_CONTRACT_KEY=$key; else unset _DS_SKILLS_CONTRACT_KEY; fi
  fi
  "$bin" "$@"
}
