#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../crates/nsh-bluetooth/android"
sha() { if command -v shasum > /dev/null; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }
find src -type f -name '*.java' | LC_ALL=C sort | while read -r f; do sha "$f"; done | sha | cut -d' ' -f1
