#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
JAR="$ROOT/crates/nsh-bluetooth/android/nsh-bluetooth.jar"
if [ ! -f "$JAR" ] || [ ! -f "$JAR.sources" ]; then
  echo "crates/nsh-bluetooth/android/nsh-bluetooth.jar is missing. Run scripts/build-jar.sh." >&2
  exit 1
fi
if [ "$("$ROOT/scripts/jar-sources.sh")" != "$(cat "$JAR.sources")" ]; then
  echo "crates/nsh-bluetooth/android/nsh-bluetooth.jar is stale: its sources changed since it was built. Run scripts/build-jar.sh." >&2
  exit 1
fi
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cp "$JAR" "$WORK/committed.jar"
cp "$JAR.sources" "$WORK/committed.sources"
"$ROOT/scripts/build-jar.sh" >/dev/null
mkdir -p "$WORK/a" "$WORK/b"
(cd "$WORK/a" && unzip -q "$WORK/committed.jar")
(cd "$WORK/b" && unzip -q "$JAR")
cp "$WORK/committed.jar" "$JAR"
cp "$WORK/committed.sources" "$JAR.sources"
list() { (cd "$1" && find . -type f ! -path './META-INF/*' | sort); }
if ! diff <(list "$WORK/a") <(list "$WORK/b") >/dev/null; then
  echo "crates/nsh-bluetooth/android/nsh-bluetooth.jar is stale: its classes differ from the sources. Run scripts/build-jar.sh." >&2
  diff <(list "$WORK/a") <(list "$WORK/b") || true
  exit 1
fi
echo "crates/nsh-bluetooth/android/nsh-bluetooth.jar matches its sources"
