#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
command -v cargo >/dev/null || export PATH="$HOME/.cargo/bin:$PATH"

step() { printf '\n== %s\n' "$1"; }

step "fmt"
cargo fmt --all --check

step "clippy"
cargo clippy --workspace --all-targets -- -D warnings

step "test"
cargo test --workspace

step "wasm build of hoard-core (CF1)"
cargo build -p hoard-core --target wasm32-unknown-unknown

step "wasm build of hoard-worker (release)"
cargo build -p hoard-worker --target wasm32-unknown-unknown --release
size=$(wc -c < target/wasm32-unknown-unknown/release/hoard_worker.wasm)
echo "$size bytes raw (before wasm-bindgen + wasm-opt; Workers limit 64 MiB)"
[ "$size" -le 67108864 ] || { echo "FAIL: worker wasm over 64 MiB"; exit 1; }

step "fitness: web UI <= 30 KB (ADR 0005)"
size=$(cat crates/hoard-core/web/* | wc -c); echo "$size bytes"; [ "$size" -le 30720 ] || { echo "FAIL: web/ over 30 KB"; exit 1; }

step "fitness: no store:: in surfaces"
surfaces=crates/hoard-local/src/surfaces
if [ ! -d "$surfaces" ]; then
  echo "skip: no surfaces dir yet"
elif grep -rnE '(\bstore::|crate::store\b|use crate::\{[^}]*\bstore\b)' "$surfaces"; then
  echo "FAIL: surfaces must not name store:: (use &Services)"
  exit 1
fi

step "fitness: cf-adapt markers <-> docs/portability.md register"
malformed=$(grep -rn 'cf-adapt' crates | grep -vE 'cf-adapt\(CF[0-9]+\)' || true)
if [ -n "$malformed" ]; then
  echo "FAIL: malformed cf-adapt marker (want cf-adapt(CFn)):"
  echo "$malformed"
  exit 1
fi
code=$(grep -rhoE 'cf-adapt\(CF[0-9]+\)' crates | grep -oE 'CF[0-9]+' | sort -u || true)
# Register rows: | CFn | where | what | how | status |
active=$(awk -F'|' '$2 ~ /^ *CF[0-9]+ *$/ { gsub(/ /, "", $2); gsub(/ /, "", $(NF-1)); if ($(NF-1) == "active") print $2 }' docs/portability.md | sort -u)
bad_code=$(comm -23 <(printf '%s\n' $code) <(printf '%s\n' $active))
bad_reg=$(comm -13 <(printf '%s\n' $code) <(printf '%s\n' $active))
if [ -n "$bad_code" ] || [ -n "$bad_reg" ]; then
  [ -n "$bad_code" ] && echo "FAIL: marker in code but not 'active' in register: $bad_code"
  [ -n "$bad_reg" ] && echo "FAIL: 'active' in register but no marker in code: $bad_reg"
  exit 1
fi
echo "ok: ${active//$'\n'/ }"

printf '\nAll checks passed.\n'
