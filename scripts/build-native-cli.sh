#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
crate_dir="$repo_root/native-cli"
output_binary="$repo_root/plasmoid/contents/code/codexbar-plasmoid"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is required to build codexbar-plasmoid." >&2
  exit 1
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required to locate Cargo build artifacts." >&2
  exit 1
fi

target_dir="$(
  cargo metadata --manifest-path "$crate_dir/Cargo.toml" --no-deps --format-version 1 \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])'
)"
cargo build --release --manifest-path "$crate_dir/Cargo.toml"
install -m 755 "$target_dir/release/codexbar-plasmoid" "$output_binary"
echo "Built $output_binary"
