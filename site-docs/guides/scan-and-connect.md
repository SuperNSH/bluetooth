---
title: Scan and Connect
summary: Find a device, connect, discover services, then read and subscribe.
---

## Scan

Filter by service UUID to see only the devices you care about. `180d` is the heart rate service. Always stop the scan.

```tsx
import { Central, parseUuid, type DeviceId } from "nsh-bluetooth";
import { rustBackend } from "nsh-bluetooth/rust";

export const central = new Central(rustBackend());

export async function findHeartRate(): Promise<DeviceId | undefined> {
  const stream = await central.scan({ serviceUuids: [parseUuid("180d")] });
  for await (const result of stream) {
    await stream.stop();
    return result.id;
  }
  return undefined;
}
```
```rust
use nsh_bluetooth::{BluetoothError, Central, DeviceId, ScanFilter, Uuid};

pub async fn find_heart_rate(central: &Central) -> Result<Option<DeviceId>, BluetoothError> {
    let mut filter = ScanFilter::default();
    filter.service_uuids.push(Uuid::parse("180d")?);
    let mut stream = central.scan(filter).await?;
    let found = stream.recv().await.map(|result| result.id);
    stream.stop().await;
    Ok(found)
}
```

The scan keeps waiting until a device appears. If you need a time limit in TSX, call `stop` from elsewhere. In Rust, `recv` and `stop` both need the stream, so race `recv()` against a timer, then call `stop()`.

## Web

Web Bluetooth has no scan stream: `scan` rejects with `ERR_BLUETOOTH_UNSUPPORTED`. Call `requestDevice` from a user gesture, such as a press handler, to open the browser's device chooser. Only services named in `filters` or `optionalServices` can be discovered afterwards.

```tsx
import { Central, parseUuid } from "nsh-bluetooth";

export async function chooseHeartRate(central: Central): Promise<string> {
  const device = await central.requestDevice({
    filters: [{ serviceUuids: [parseUuid("180d")] }],
    optionalServices: [parseUuid("180f")],
  });
  return device.id;
}
```
```rust
use nsh_bluetooth::{BluetoothError, Central, DeviceFilter, DeviceInfo, RequestDeviceOptions, Uuid};

pub async fn choose_heart_rate(central: &Central) -> Result<DeviceInfo, BluetoothError> {
    central
        .request_device(RequestDeviceOptions {
            filters: vec![DeviceFilter {
                service_uuids: vec![Uuid::parse("180d")?],
                ..Default::default()
            }],
            optional_services: vec![Uuid::parse("180f")?],
        })
        .await
}
```

## Connect and subscribe

Call `discoverServices` before any GATT operation. Services are cached per device. `2a37` is the heart rate measurement characteristic.

```tsx
import { type Central } from "nsh-bluetooth";

export async function firstReading(central: Central, id: string): Promise<Uint8Array | undefined> {
  const device = central.device(id);
  await device.connect({ timeout: 10_000 });
  try {
    await device.discoverServices();
    for await (const notification of await device.subscribe("2a37")) {
      return notification.value;
    }
    return undefined;
  } finally {
    await device.disconnect();
  }
}
```
```rust
use std::time::Duration;
use nsh_bluetooth::{BluetoothError, Central, ConnectOptions, DeviceId, Uuid};

pub async fn first_reading(central: &Central, id: &DeviceId) -> Result<Vec<u8>, BluetoothError> {
    let device = central.device(id);
    let mut options = ConnectOptions::default();
    options.timeout = Some(Duration::from_secs(10));
    device.connect(options).await?;
    let value = async {
        device.discover_services().await?;
        let characteristic = device.characteristic(Uuid::parse("2a37")?)?.clone();
        let mut notifications = device.subscribe_characteristic(&characteristic).await?;
        let value = notifications.recv().await.map(|notification| notification.value);
        Ok::<_, BluetoothError>(value.unwrap_or_default())
    }
    .await;
    device.disconnect().await?;
    value
}
```

To read or write, use `read` and `write` in TSX, or `read_characteristic` and `write_characteristic` in Rust. TSX writes wait for a response unless you pass `withoutResponse`. In Rust, pass `WriteType::WithResponse` or `WriteType::WithoutResponse`.

`maxAttempts` (`max_attempts`) only retries connect failures with status 133. In TSX, `rustBackend()` errors carry no status, so it never retries there.

In TSX, a connect `timeout` or `cancelConnect` rejects your call but does not stop the native connect. The device can still connect afterwards.

## Errors

Every failure has a code that starts with `ERR_BLUETOOTH_`. In TSX, `asBluetoothError` turns an unknown error into a `BluetoothError`. In Rust, call `code()` on the error.
