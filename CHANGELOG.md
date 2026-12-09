# Changelog

## [Unreleased]

- Require NSH 0.9 and nsh-permissions 0.3.

## [0.2.0] - 2026-12-05

- Add the NSH 0.8 native module: `#[native_module("nsh-bluetooth/native")]` and `#[class] NativeBluetooth`.
- Add the lazy permission gate through `nsh-permissions` 0.2: `checkPermission` never prompts, `requestPermission` is the explicit prompt, and `Central`/`Server` are built only after authorization.
- Add the tagged native event queue and pumps, with one TypeScript dispatcher fanning events out to the API's independent async iterables.
- Add iOS/macOS usage descriptions, the macOS Bluetooth entitlement and Android Bluetooth permissions.
- Add the memory-backed package app, the demo, packaging checks and the cross-target CI jobs.
- First CI run for the module: [47438324326](https://github.com/SuperNSH/bluetooth/actions/runs/47438324326), green on all 12 executed checks on 2026-12-05; the demo matrix is skipped on pull requests.

## [0.1.0] - 2026-11-24

- First release on crates.io.
