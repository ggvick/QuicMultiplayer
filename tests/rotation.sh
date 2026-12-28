#!/usr/bin/env bash
set -euo pipefail
cargo build --locked --example relay_check
dir=$(mktemp -d "$PWD/.local/rotation.XXXXXX")
trap 'find "$dir" -type f -delete; rmdir "$dir"' EXIT
python3 tests/fixtures.py "$dir"
NODE_EXTRA_CA_CERTS="$dir/ca.pem" node tests/rotation.mjs "$dir"
