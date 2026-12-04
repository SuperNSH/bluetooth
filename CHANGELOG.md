# Changelog

## [Unreleased]

- Add the NSH 0.8 native module: `#[native_module("nsh-bluetooth/native")]` and `#[class] NativeBluetooth`.
- Add lazy, permission-gated `Central` and `Server` construction through `nsh-permissions` 0.2; `checkPermission` never prompts, `requestPermission` is the explicit prompt.
- Add the tagged native event queue and pumps for adapter state, scans, connections, notifications and GATT requests; `stopEvents` clears the queue and resolves `nextEvent` with null.
- Add the single TS dispatcher with bounded per-channel fan-out for state, connections, scans, notifications and server requests.
- Add `nsh-bluetooth`, `/rust` and `/memory` crate exports, the memory-backed package test app, the demo, packaging metadata and `scripts/check-nsh-add.sh`.
- Add iOS/macOS Bluetooth usage descriptions, the macOS Bluetooth entitlement and Android Bluetooth permissions.

## [0.1.0] - 2026-11-24

- First release on crates.io.
