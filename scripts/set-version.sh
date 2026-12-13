#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

new="$1"
if [[ ! "$new" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "invalid version: $new" >&2
    exit 1
fi

sed -i "0,/^version = /s/^version = \".*\"/version = \"${new}\"/" Cargo.toml
cargo check --quiet
