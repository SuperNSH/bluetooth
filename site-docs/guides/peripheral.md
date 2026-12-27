---
title: Act as a Peripheral
summary: Serve a GATT characteristic, advertise it and answer subscribers.
---

## Serve and advertise

Peripheral mode works on macOS, iOS, Android, Windows and Linux. Add the service first, then advertise its UUID.

```tsx
import { parseUuid, Server, type Service } from "nsh-bluetooth";
import { rustBackend } from "nsh-bluetooth/rust";

const server = new Server(rustBackend());
const serviceUuid = parseUuid("180f");
const levelUuid = parseUuid("2a19");

const service: Service = {
  uuid: serviceUuid,
  primary: true,
  includedServices: [],
  characteristics: [
    {
      uuid: levelUuid,
      serviceUuid,
      properties: { read: true, notify: true },
      descriptors: [],
    },
  ],
};

export async function startBatteryService(): Promise<void> {
  await server.addService(service);
  await server.setCharacteristicValue(serviceUuid, levelUuid, new Uint8Array([80]));
  await server.advertise({ localName: "Demo battery", serviceUuids: [serviceUuid] });
}

export async function updateLevel(level: number): Promise<void> {
  await server.notify(serviceUuid, levelUuid, new Uint8Array([level]));
}
```

## In Rust

`Server::platform_server` returns `ERR_BLUETOOTH_UNSUPPORTED` where there is no peripheral role.

```rust
use nsh_bluetooth::{AdvertiseOptions, BluetoothError, Server, Service, Uuid};

pub async fn serve(service: Service, value: Vec<u8>, characteristic: Uuid) -> Result<Server, BluetoothError> {
    let server = Server::platform_server()?;
    let uuid = service.uuid.clone();
    server.add_service(service).await?;
    server.set_characteristic_value(uuid.clone(), characteristic, value).await?;
    server
        .advertise(AdvertiseOptions {
            local_name: Some("Demo battery".to_owned()),
            service_uuids: vec![uuid],
        })
        .await?;
    Ok(server)
}
```

## Stop

Call `stopAdvertising` (`stop_advertising`), then `removeService` (`remove_service`). Read and write requests from centrals arrive on `requests()`.

## Test without a radio

In TSX, `createMemoryBackend` and `createMemoryServerBackend` from `nsh-bluetooth/memory` replace the radio. In Rust, use `FakeBackend` and `FakeServerBackend`.
