#!/usr/bin/env bash
# The language core must not depend on Bevy or Prism (proposal §12, requirement R12).
#
#  1. no core crate has bevy*, prism*, wgpu or winit anywhere in its dependency closure
#     (normal, build and dev edges);
#  2. mlua (Lua 5.4, for the comparison benchmarks) and rowan (the tree spike) never reach a core
#     crate either, and mlua is only a dev-dependency of gobo-bench;
#  3. the spikes and `bevy/` (bevy_gobo and the gate harness: the only places Bevy may appear,
#     each with its own workspace and lockfile) are not members of this workspace;
#  4. no manifest under crates/ names a forbidden crate.
set -euo pipefail
cd "$(dirname "$0")/.."

CORE=(gobo-syntax gobo-core gobo-host gobo-host-macros gobo gobo-cli gobo-lsp gobo-dap)
FORBID='^(bevy|prism|wgpu|winit|mlua|rowan)'
fail=0

for c in "${CORE[@]}"; do
  deps=$(cargo tree -p "$c" -e normal,build,dev --prefix none --offline 2>/dev/null | awk '{print $1}' | sort -u)
  if [ -z "$deps" ]; then echo "FAIL: could not read the dependency tree of $c"; fail=1; continue; fi
  if hit=$(echo "$deps" | grep -E "$FORBID"); then
    echo "FAIL: $c depends on: $(echo "$hit" | tr '\n' ' ')"
    fail=1
  else
    echo "ok:   $c ($(echo "$deps" | wc -l | tr -d ' ') crates in its closure, none forbidden)"
  fi
done

# mlua is a dev-dependency of the bench crate only
if cargo tree -p gobo-bench -e normal,build --prefix none --offline 2>/dev/null | awk '{print $1}' | grep -qE '^mlua'; then
  echo "FAIL: gobo-bench links mlua in a normal or build dependency (it must be dev-only)"
  fail=1
else
  echo "ok:   mlua is not a normal dependency of gobo-bench"
fi

# spikes are outside the workspace
members=$(cargo metadata --no-deps --format-version 1 --offline | python3 -c 'import json,sys; print("\n".join(sorted(p["name"] for p in json.load(sys.stdin)["packages"])))')
if echo "$members" | grep -qE '^(spike|bevy_gobo|gobo-gate)'; then
  echo "FAIL: a spike, bevy_gobo or the gate harness is a workspace member"
  fail=1
else
  echo "ok:   workspace members: $(echo "$members" | tr '\n' ' ')"
fi

# manifests
if grep -rEn '^\s*(bevy|prism)[A-Za-z_-]*\s*(=|\.)' crates/*/Cargo.toml; then
  echo "FAIL: a manifest under crates/ names bevy or prism"
  fail=1
else
  echo "ok:   no manifest under crates/ names bevy or prism"
fi

exit $fail
