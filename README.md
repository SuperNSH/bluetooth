# nsh-bluetooth

BLE central and peripheral roles for NSH apps.

Part of the Native Shell (NSH) capability set. Same layout as the other SuperNSH repos: a Rust crate, docs in `docs/`, CI on GitHub Actions, and a web status page on GitHub Pages at https://supernsh.github.io/bluetooth/.

## Install

As a normal crate:

```sh
cargo add nsh-bluetooth
```

As an NSH module, add the crate's package path (or the published version) to the app's `nsh.json`:

```json
"dependencies": {
  "nsh-bluetooth": { "path": "../nsh-bluetooth/crates/nsh-bluetooth" }
}
```

`"dependencies"` installs the module's TSX exports. `"rust"` only links an app's own crate and does not make `nsh-bluetooth` importable.

The crate exports `nsh-bluetooth` (the pure API), `nsh-bluetooth/memory` (the fake backend) and `nsh-bluetooth/rust` (the native backend). The native class is registered as `nsh-bluetooth/native`.

## Status

The Rust crate and the TypeScript package share the same `ERR_BLUETOOTH_*` codes and behavior; the names match except one split [docs/parity.md](docs/parity.md) documents (Rust `read_characteristic` / `write_characteristic` / `subscribe_characteristic` vs TypeScript `device.read` / `device.write` / `device.subscribe`). The contract both halves implement is [docs/goals.md](docs/goals.md); the choices behind it are in [docs/decisions.md](docs/decisions.md).

The NSH 0.8 module adds:

- `NativeBluetooth`, a `#[class]` registered by `#[native_module("nsh-bluetooth/native")]`.
- Lazy `Central` and `Server` construction. Neither CoreBluetooth object exists until the permission gate runs; `NativeBluetooth::new()` only stores empty state.
- `checkPermission` (non-prompting) and `requestPermission`, backed by `nsh-permissions`. `requestPermission` is the explicit prompt; every first call that needs a radio asks through the same gate.
- One native event queue with tagged `NativeBluetoothEvent` values (adapter state, scan result, scan ended, connected, disconnected, notification, GATT request) and a single TS dispatcher that fans events out to the API's independent async iterables.
- The full method set from the plan: adapter, scan, connection, GATT client, GATT server, advertising, event pump and permission calls. See `nsh-bluetooth/native` generated declarations.
- Crate metadata for iOS and macOS usage descriptions, the macOS Bluetooth entitlement, and Android Bluetooth permissions.

CI (`.github/workflows/ci.yml`) runs on every push:

- `cargo fmt --all -- --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test --all-targets` on ubuntu, macos and windows
- `scripts/publish-crates.sh verify` and `scripts/check-nsh-add.sh`
- cross-check clippy for iOS device, iOS simulator, Android, wasm, Windows GNU and Linux
- `nsh check`, `nsh build`, `nsh test`, `npm ci`, `npm run typecheck` and `npm test` in `packages/nsh-bluetooth`
- the demo matrix (macOS arm64/x86_64, Linux x86_64/arm64, Windows x86_64/arm64, iOS simulator, Android, web) on master

## Verification

All 30 edge cases in [docs/goals.md](docs/goals.md) have a test of the same name in both languages, and both halves carry the same 35 error codes. The 0.2.0 tree passed run [47438324326](https://github.com/SuperNSH/bluetooth/actions/runs/47438324326) on 2026-12-05 at `cc8b554`: all 12 executed checks were green — format, rust on ubuntu, macos and windows, package, typescript and the six cross-target checks. The demo matrix was skipped because it was a pull-request run; it runs on `master`. The previous published baseline, run [43992213910](https://github.com/SuperNSH/bluetooth/actions/runs/43992213910) on `4624e7c`, covered the 0.1.0 tree.

Local commands are for iteration only. They are not acceptance evidence; this repo's rule is that CI compiles and tests everything.

## Limits

- **No real radio.** No CI runner has Bluetooth hardware. Tests use the fake backend in both languages. The Apple, Android, Windows, Linux and web bridges are compiled and clippy-checked, not exercised against a real stack.
- **Android host bridge.** The Android backend asks the host for `dev.supernsh.nsh.BluetoothBridge`. NSH 0.8.0 and 0.8.1 do not ship that class, so an app on Android packages and launches but reports `ERR_BLUETOOTH_UNSUPPORTED` when it touches the radio. This is a host limitation, not a permission or packaging failure.
- **Android 11 and older scanning.** `nsh-cli` 0.8.0 writes bare `<uses-permission>` entries and cannot add `android:usesPermissionFlags="neverForLocation"` or a `maxSdkVersion`. If the app supports Android 11 or older, it must also declare and obtain location permission/services for scans; Android 12+ uses the three Bluetooth runtime permissions declared by the crate.
- **Desktop and web permissions.** `checkPermission` follows `nsh-permissions`: Windows, Linux and web have no Bluetooth permission, so it rejects `ERR_BLUETOOTH_UNSUPPORTED`. The permission gate itself is skipped on those platforms, as it is for the native module's radio calls.
- **State-change and discovery-only codes.** `ERR_BLUETOOTH_STATE_CHANGE_FAILED`, `ERR_BLUETOOTH_CHARACTERISTICS_NOT_DISCOVERED` and `ERR_BLUETOOTH_DESCRIPTORS_NOT_DISCOVERED` exist as codes but no call fires them today (docs/parity.md).

## Layout

- `crates/nsh-bluetooth/`: the Rust crate, the `#[native_module]` registration and the crate `tsx/` exports.
- `packages/nsh-bluetooth/`: the TypeScript package that mirrors the crate, plus the memory-backed NSH test app.
- `examples/demo/`: the NSH demo app; it requests permission, scans, connects, and shows connection and notification events.
- `docs/goals.md`: the contract — goals, acceptance criteria, the error-code table, and the edge cases with their canonical test names.
- `docs/decisions.md`: each choice and why.
- `docs/parity.md`: API parity with flutter_blue_plus and react-native-ble-plx.
- `docs/brief.md`: options and research notes from the bootstrap.
- `site/`: static status page, published by `.github/workflows/pages.yml`.

## Checks

CI installs NSH and runs the Rust, package, cross-target and TypeScript gates. The memory-backed package app keeps `nsh test` off real hardware.

## Licence

MIT. See [LICENSE](LICENSE).

Repository: https://github.com/SuperNSH/bluetooth
