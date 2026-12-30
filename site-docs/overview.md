---
title: Overview & Installation
summary: Bluetooth Low Energy central and peripheral roles for Native Shell Rust and TSX apps.
---

## What it is

`nsh-bluetooth` lets a Native Shell app act as a BLE central (scan, connect, read, write, subscribe) or as a peripheral (serve a GATT service and advertise it). On the web the central role uses the browser's device chooser; scanning and the peripheral role are not available there.

## Installation

```bash
# TSX
nsh add nsh-bluetooth

# Rust
cargo add nsh-bluetooth
```

## Quick Start

In TSX, pass `rustBackend()` to `Central`. `platformCentral()` without an argument is an unsupported backend.

```tsx
import { Central } from "nsh-bluetooth";
import { rustBackend } from "nsh-bluetooth/rust";

const central = new Central(rustBackend());

export async function listDevices(): Promise<void> {
  const stream = await central.scan({});
  for await (const result of stream) {
    console.log(result.id, result.name, result.rssi);
    await stream.stop();
  }
}
```
```rust
use nsh_bluetooth::{BluetoothError, Central, ScanFilter};

pub async fn list_devices() -> Result<(), BluetoothError> {
    let central = Central::platform_central();
    let mut stream = central.scan(ScanFilter::default()).await?;
    if let Some(result) = stream.recv().await {
        println!("{} {:?} {:?}", result.id.as_str(), result.name, result.rssi);
    }
    stream.stop().await;
    Ok(())
}
```

On the web, choose a device with `requestDevice` (`request_device`) instead of scanning; see [Scan and Connect](/bluetooth/latest/docs/guides/scan-and-connect/).

## Permissions

The crate declares the Apple usage descriptions, the macOS entitlement and the Android Bluetooth permissions.

On Android, scanning also needs location. The crate does not declare it, and does not mark `BLUETOOTH_SCAN` with `neverForLocation`. Android then [requires `ACCESS_FINE_LOCATION`](https://developer.android.com/develop/connectivity/bluetooth/bt-permissions). Declare it in your app's `nsh.json`:

```json
{
  "android": {
    "permissions": [
      "android.permission.ACCESS_FINE_LOCATION",
      "android.permission.ACCESS_COARSE_LOCATION"
    ]
  }
}
```

Then add the permissions library:

```bash
# TSX
nsh add nsh-permissions

# Rust
cargo add nsh-permissions
```

Call this before you scan. The TSX backend asks for Bluetooth itself. The Rust `Central` and `Server` do not, so the Rust code asks for both. The user must allow precise location.

```tsx
import { platform } from "nsh";
import { Permissions } from "nsh-permissions";

export async function allowScanning(): Promise<boolean> {
  if (platform.os !== "android") return true;
  return (await new Permissions().request("locationWhenInUse")) === "granted";
}
```

```rust
use nsh_permissions::{Permission, Permissions, PermissionsError, Status};

pub async fn allow_scanning() -> Result<bool, PermissionsError> {
    let permissions = Permissions::new();
    if cfg!(any(target_vendor = "apple", target_os = "android"))
        && permissions.request(Permission::Bluetooth).await? != Status::Granted
    {
        return Ok(false);
    }
    if cfg!(target_os = "android") {
        return Ok(permissions.request(Permission::LocationWhenInUse).await? == Status::Granted);
    }
    Ok(true)
}
```

On Android 11 or older, location services must also be on.

## Platform support

| Platform | Central | Peripheral | Backend |
|---|---|---|---|
| macOS, iOS | yes | yes | CoreBluetooth |
| Android | yes | yes | packaged Java bridge |
| Windows | yes | yes | WinRT |
| Linux | yes | yes | BlueZ |
| Web | chooser only (no scan) | no | Web Bluetooth |

## Limits

- **Web is chooser-only and Chromium-only.** Call `requestDevice` from a user gesture to pick a device in Chrome or Edge on desktop, or Chrome on Android, over HTTPS or localhost. Chrome on Linux needs the experimental Web Bluetooth flag, and Firefox and WebKit browsers such as Safari have no Web Bluetooth. `scan`, `readRssi`, `requestMtu` and the peripheral role return `ERR_BLUETOOTH_UNSUPPORTED`; only services named in `filters` or `optionalServices` can be discovered, and adapter state is `on` or `unsupported`. Building for the web needs the `wasm32-unknown-unknown` Rust target, a clang that compiles to WebAssembly and `wasm-bindgen-cli` 0.2.129. The wasm bridge has a scripted test in Node, not a browser test.
- `requestMtu` only asks for your value on Android. Apple, Windows and Linux ignore it and report the current size.
- `readRssi` on Windows returns the last advertised value. On Linux it is the value BlueZ holds.
- On Apple, `systemDevices` with an empty list returns nothing.
- One scan and one advertisement run at a time.
- The project README says the platform bridges have not been run against a real radio.

Next: [Scan and connect](/bluetooth/latest/docs/guides/scan-and-connect/).
