#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

version=$(cargo metadata --no-deps --format-version 1 | jq -er '.packages[] | select(.name == "nsh-bluetooth") | .version')
package=$PWD/target/package/nsh-bluetooth-$version
if [ ! -d "$package" ]; then
  [ -f "$package.crate" ] || { echo "missing $package.crate; run scripts/publish-crates.sh verify first" >&2; exit 1; }
  tar xzf "$package.crate" -C target/package
fi

app=$(mktemp -d)
trap 'rm -rf "$app"' EXIT
cd "$app"
echo '{ "name": "consumer", "id": "dev.supernsh.consumer", "entry": "App.tsx" }' > nsh.json
cat > App.tsx <<'TSX'
import { mount, Text } from "nsh";
import { Central } from "nsh-bluetooth";
import { createMemoryBackend } from "nsh-bluetooth/memory";
import { rustBackend } from "nsh-bluetooth/rust";

const central = new Central(createMemoryBackend());
const label = `${typeof central.scan}:${typeof rustBackend}`;

mount(() => <Text>{label}</Text>);
TSX
nsh init .
nsh add --path "$package"
nsh check
grep -q 'nextEvent(): Promise<NativeBluetoothEvent | null>;' .nsh/types/nsh-bluetooth/native.d.ts
grep -q 'requestPermission(): Promise<string>;' .nsh/types/nsh-bluetooth/native.d.ts
grep -q 'readRssi(id: string): Promise<number>;' .nsh/types/nsh-bluetooth/native.d.ts
grep -q 'startScan(scanId: number, filter?: NativeScanFilter | null): Promise<void>;' .nsh/types/nsh-bluetooth/native.d.ts
grep -q 'stopEvents(): Promise<void>;' .nsh/types/nsh-bluetooth/native.d.ts
grep -q 'startAdvertising(options?: NativeAdvertiseOptions | null): Promise<void>;' .nsh/types/nsh-bluetooth/native.d.ts
nsh build
sed -i.bak 's/Central/Centralx/g' App.tsx
if nsh check > check.log 2>&1; then echo "nsh check accepted a misspelled import" >&2; exit 1; fi
grep -q "Centralx" check.log
