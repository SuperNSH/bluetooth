# nsh-bluetooth

BLE central and peripheral roles for [Native Shell](https://nsh.dev) apps, in Rust and TSX: adapter state, scanning, connections, GATT client and server, advertising, and notifications. The native backends are CoreBluetooth on Apple, a packaged Android bridge, WinRT on Windows, BlueZ on Linux, and Web Bluetooth in the browser.

What it does:

- **Central:** reads adapter state, scans with service and device filters, lists system devices, and streams connection events.
- **Device:** discovers services, characteristics and descriptors, then reads, writes, subscribes, requests an MTU and reads RSSI.
- **Server:** registers services, advertises, sets characteristic values, notifies subscribers and streams GATT requests.
- **Native module:** gates the radio through `nsh-permissions`, keeps one tagged event queue, and fans events out to independent TSX async iterables.

`docs/parity.md` maps flutter_blue_plus and react-native-ble-plx onto this API. `docs/goals.md` is the contract, `docs/decisions.md` records the choices, and `docs/brief.md` holds the background research.

## Install

In the app's directory:

```sh
nsh add nsh-bluetooth
```

Needs NSH 0.12.0 or later. The TSX imports are `nsh-bluetooth`, `nsh-bluetooth/rust` and `nsh-bluetooth/memory`. The native class is registered as `nsh-bluetooth/native`.

## Try the demo

The demo in `examples/demo` requests Bluetooth permission, scans for devices, connects to the first one it sees, discovers services, and shows connection and notification events. In a browser it opens the device chooser instead of scanning. Open it at https://supernsh.github.io/bluetooth/, or download a build of the latest `master`:

| Platform | Download |
|---|---|
| macOS (Apple silicon) | [bluetooth-demo-macos-arm64.zip](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-macos-arm64.zip) |
| macOS (Intel) | [bluetooth-demo-macos-x86_64.zip](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-macos-x86_64.zip) |
| Linux x86_64 | [bluetooth-demo-linux-x86_64.tar.gz](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-linux-x86_64.tar.gz) |
| Linux arm64 | [bluetooth-demo-linux-arm64.tar.gz](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-linux-arm64.tar.gz) |
| Windows x86_64 | [bluetooth-demo-windows-x86_64.zip](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-windows-x86_64.zip) |
| Windows arm64 | [bluetooth-demo-windows-arm64.zip](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-windows-arm64.zip) |
| iOS simulator | [bluetooth-demo-ios-simulator.zip](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-ios-simulator.zip) |
| Android (arm64) | [bluetooth-demo-android.apk](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-android.apk) |
| Web (static site) | [bluetooth-demo-web.tar.gz](https://github.com/SuperNSH/bluetooth/releases/latest/download/bluetooth-demo-web.tar.gz) |

The macOS builds are ad hoc signed, not notarized. Clear the quarantine flag before opening one: `xattr -dr com.apple.quarantine <the unzipped .app>`. The iOS build is an arm64 simulator build; install it with `xcrun simctl install booted <the unzipped .app>`.

## Install and use it in Rust

Add the crate to `Cargo.toml`:

```toml
[dependencies]
nsh-bluetooth = "0.7"
```

```rust
use nsh_bluetooth::{AdapterState, BluetoothError, Central, ScanFilter};

async fn adapter_state(central: &Central) -> Result<AdapterState, BluetoothError> {
    central.state().await
}

async fn scan(central: &Central) -> Result<(), BluetoothError> {
    let mut stream = central.scan(ScanFilter::default()).await?;
    while let Some(result) = stream.recv().await {
        println!("{} {:?}", result.id.as_str(), result.rssi);
        stream.stop().await;
        break;
    }
    Ok(())
}
```

`examples/rust-app` is a complete app with a headless test.

## Install and use it in TSX

After `nsh add nsh-bluetooth`, import the package. From a local checkout instead, add a path dependency in the app's `nsh.json`:

```json
{
  "dependencies": {
    "nsh-bluetooth": { "path": "path/to/bluetooth" }
  }
}
```

```tsx
import { mount, Text, View } from "nsh";
import { Central } from "nsh-bluetooth";
import { NativeBluetooth } from "nsh-bluetooth/native";
import { rustBackend } from "nsh-bluetooth/rust";

const permissions = new NativeBluetooth();
const central = new Central(rustBackend());

async function start(): Promise<void> {
  if ((await permissions.requestPermission()) !== "granted") return;
  const stream = await central.scan({});
  for await (const result of stream) {
    console.log(result.id, result.rssi);
    await stream.stop();
    break;
  }
}

function App() {
  return (
    <View class="flex-1 p-4">
      <Text role="button" onPress={start}>Scan</Text>
    </View>
  );
}

mount(App);
```

On the web, call `central.requestDevice(...)` from a press handler instead of `scan`: Web Bluetooth opens the browser's device chooser and rejects scans with `ERR_BLUETOOTH_UNSUPPORTED`. Pass every service you want to use in `filters` or `optionalServices`.

`examples/demo` is a complete app: it requests permission and scans on native platforms, opens the device chooser on the web, then connects, discovers services and subscribes to a notification. `examples/tsx-app` holds the TSX example and the test suite. `nsh-bluetooth/memory` provides the in-process backend those tests use.

## Platforms

| Platform | Central | Peripheral | Backend | Status |
|---|---|---|---|---|
| iOS, macOS | yes | yes | CoreBluetooth through `objc2-core-bluetooth` | Builds in CI; no radio in CI |
| Android | yes | yes | `dev.supernsh.nsh.BluetoothBridge` JAR, packaged by `android.libraries` | Builds and packages in CI; not exercised on hardware |
| Windows | yes | yes | WinRT through `windows` | Builds and tests in CI with the fake backend |
| Linux | yes | yes | BlueZ through `bluer` | Builds in CI; no radio in CI |
| Web | chooser only (no scan) | no | Web Bluetooth through `wasm-bindgen` | Builds in CI and has a scripted wasm test; not run in a real browser |

## Limits

- **No real radio in CI.** Rust tests use the fake backend and TSX tests use the memory backend; the wasm bridge runs against a scripted `navigator.bluetooth`. No test touches a real adapter or a real browser.
- **Android bridge.** The `dev.supernsh.nsh.BluetoothBridge` JAR ships in the crate and NSH packages it into the APK. The Android path is compile- and package-checked; no runner has a Bluetooth radio, so it has not been run on a device.
- **Android 11 and older scanning.** `nsh-cli` 0.8.1 writes bare `<uses-permission>` entries and cannot add `android:usesPermissionFlags="neverForLocation"` or a `maxSdkVersion`. An app that supports Android 11 or older must also declare and obtain location permission/services for scans; Android 12+ uses the three Bluetooth runtime permissions declared by the crate.
- **Desktop and web permissions.** On Windows, Linux and web, `checkPermission` and `requestPermission` return `granted` without a prompt; the gate only runs on Apple and Android. On the web the browser's device chooser is the prompt.
- **Reserved codes.** `ERR_BLUETOOTH_STATE_CHANGE_FAILED`, `ERR_BLUETOOTH_CHARACTERISTICS_NOT_DISCOVERED` and `ERR_BLUETOOTH_DESCRIPTORS_NOT_DISCOVERED` exist, but no call fires them today (`docs/parity.md`).
- **Web is Chromium-only and chooser-only.** Web Bluetooth works in Chrome and Edge on desktop and Chrome on Android, over HTTPS or localhost, and `requestDevice` must be called from a user gesture (Chrome on Linux needs the experimental Web Bluetooth flag). `scan`, `readRssi`, `requestMtu` and the peripheral role return `ERR_BLUETOOTH_UNSUPPORTED`; only services named in `filters` or `optionalServices` can be discovered, adapter state is `on` or `unsupported`, and Firefox and WebKit browsers such as Safari do not provide Web Bluetooth. Building for the web needs the `wasm32-unknown-unknown` Rust target, a clang that compiles to WebAssembly and `wasm-bindgen-cli` 0.2.129.

## What CI does

CI runs on every push to `master` and on pull requests, on GitHub's runners:

- **Format:** `cargo fmt --check` for the root crate and `examples/rust-app`.
- **Rust** on Ubuntu, macOS and Windows: Clippy with `-D warnings` over all targets and the test suite for `nsh-bluetooth` and `examples/rust-app`. The macOS job also runs Clippy for iOS and the iOS simulator.
- **Package:** `scripts/publish-crates.sh verify` and `scripts/check-nsh-add.sh`, which installs the packaged `.crate` into a fresh TSX app and checks the exports and generated native declarations.
- **Cross-check** for Android and wasm: Clippy for each target, which compiles each bridge.
- **Web:** the wasm bridge is tested with `wasm-bindgen-test` against a scripted `navigator.bluetooth` in Node.
- **TypeScript:** `nsh check`, `nsh build` with no warnings, and `nsh test` in `examples/tsx-app`, plus `nsh check` in `examples/demo`.
- **Android library:** `scripts/check-jar.sh` verifies the committed bridge JAR matches `android/src/`.
- **Demo**, on `master` only: the demo is packaged for macOS and Windows on both x86_64 and arm64, Linux on x86_64 and arm64, the iOS simulator, Android and the web, and the `latest` release is replaced with those nine builds. The Apple builds are added when their Macs finish; until then the release keeps the previous ones and says so.
- **Pages**, on `master` only: the demo's web build is deployed to https://supernsh.github.io/bluetooth/.

Every edge case in `docs/goals.md` has a Rust test in `tests/` and a TSX test in `examples/tsx-app/tests/` under the same name. Both halves carry the same 35 error codes.

## Layout

- `src/`: the Rust crate, the platform bridges and the `#[native_module]` registration.
- `tsx/`: the TypeScript bindings, including the memory backend and the native dispatcher.
- `tests/`: the Rust integration tests.
- `examples/demo/`: the user-facing demo app.
- `examples/tsx-app/`: the TSX example and its tests.
- `examples/rust-app/`: the Rust example and its headless test.
- `android/`: the Bluetooth bridge Java source and the committed JAR.

## Development

Nothing builds on a developer's machine. Compile, test and package in CI, and read the results with `gh run`. `cargo fmt` is the only local command the repo expects.

## License

MIT, as in `LICENSE`.
