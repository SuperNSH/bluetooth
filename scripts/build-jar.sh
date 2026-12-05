#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
A="$ROOT/crates/nsh-bluetooth/android"
SDK=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}
PLATFORM=${NSH_BLUETOOTH_ANDROID_PLATFORM:-$(ls -d "$SDK"/platforms/android-* | sort -V | tail -1)}
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/classes"
javac --release 11 -Xlint:all,-deprecation -Werror -cp "$PLATFORM/android.jar" -d "$WORK/classes" $(find "$A/src" -name '*.java')
rm -f "$A/nsh-bluetooth.jar"
(cd "$WORK/classes" && find . -exec touch -t 202601010000 {} + && zip -qrX "$A/nsh-bluetooth.jar" .)
"$ROOT/scripts/jar-sources.sh" > "$A/nsh-bluetooth.jar.sources"
echo "built $A/nsh-bluetooth.jar"
