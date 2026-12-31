# Changelog

## [0.7.2] - 2026-12-31

- Require NSH 0.12.0.
- Use `nsh-permissions` 0.7.1.

## [0.7.1] - 2026-12-30

- Require NSH 0.12.0.

## [0.7.0] - 2026-12-28

- **Breaking (Rust):** `Device::services()`, `Device::service()` and `Device::characteristic()` return owned values instead of references. `Server::is_advertising` is `async` and asks the platform. `Descriptor` has a new `value` field.
- **Breaking:** Linux without a BlueZ service answers `ERR_BLUETOOTH_UNSUPPORTED` instead of `ERR_BLUETOOTH_BACKEND`. Web: `requestMtu` answers `ERR_BLUETOOTH_UNSUPPORTED` instead of 23, and calls time out after 30 s.
- **Breaking:** `systemDevices` returns only connected devices, and writing the `0x2902` descriptor answers `ERR_BLUETOOTH_DESCRIPTOR_WRITE_NOT_ALLOWED` everywhere.
- After a lost connection, GATT calls answer `ERR_BLUETOOTH_DISCONNECTED`. Services are found again after a reconnect, and `cancelConnect` cancels the attempt in the system.
- A scan that fails reports why, through `ScanStream::error` in Rust, and `ScanStream.error()` and a thrown error in TSX.
- New: `Central::request_device` (`requestDevice`) with filters, `characteristicIn` and `descriptorIn`.
- TSX: `platformCentral()` and `platformServer()` use the native backend.
- Android: the permission prompt works, and scanning on Android 12 and later needs no location permission. Long writes, served descriptors and included services work. The adapter name is restored after advertising.
- Apple: notifications and writes wait for the system to be ready. Served services refuse unsupported properties and descriptors with `ERR_BLUETOOTH_UNSUPPORTED`.
- Windows: connect holds the link and sends the connected event, and the GATT server serves descriptors. Advertising sends no local name and needs at least one served service. Unknown service UUIDs, and secondary or included services, are refused.
- Linux: descriptors are served, included services are refused, and the scan name no longer falls back to the BlueZ alias.
- Web: the browser backend works, with the device chooser, GATT and notifications.
- Not tested: radio traffic between two real devices.

## [0.6.0] - 2026-12-27

- Require NSH 0.11.1.

## [0.5.0] - 2026-12-24

- Require NSH 0.11.0 and `nsh-permissions` 0.5.

## [0.4.0] - 2026-12-18

- Require NSH 0.10.1 and nsh-permissions 0.4.

## [0.3.0] - 2026-12-09

- Require NSH 0.9 and nsh-permissions 0.3.
- CI run [48426430953](https://github.com/SuperNSH/bluetooth/actions/runs/48426430953) passed every Linux, Windows, Android and web job; with GitHub's macOS runners unavailable, the macOS and iOS jobs' commands passed locally on 2026-12-09.

## [0.2.0] - 2026-12-05

- Add the NSH 0.8 native module: `#[native_module("nsh-bluetooth/native")]` and `#[class] NativeBluetooth`.
- Add the lazy permission gate through `nsh-permissions` 0.2: `checkPermission` never prompts, `requestPermission` is the explicit prompt, and `Central`/`Server` are built only after authorization.
- Add the tagged native event queue and pumps, with one TypeScript dispatcher fanning events out to the API's independent async iterables.
- Add iOS/macOS usage descriptions, the macOS Bluetooth entitlement and Android Bluetooth permissions.
- Add the memory-backed package app, the demo, packaging checks and the cross-target CI jobs.
- First CI run for the module: [47438324326](https://github.com/SuperNSH/bluetooth/actions/runs/47438324326), green on all 12 executed checks on 2026-12-05; the demo matrix is skipped on pull requests.

## [0.1.0] - 2026-11-24

- First release on crates.io.
