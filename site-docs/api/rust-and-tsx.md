---
title: Rust & TSX API
summary: Public exports of the nsh-bluetooth crate and TSX package.
---

## Rust

| Export | Purpose |
|---|---|
| `Central` | `new`, `platform_central`, `is_supported`, `state`, `state_changes`, `scan`, `request_device`, `system_devices`, `device`, `connection_events` |
| `ScanStream` | `recv`, `stop` |
| `Device`, `ConnectOptions` | `id`, `connect`, `cancel_connect`, `disconnect`, `is_connected`, `read_rssi`, `request_mtu`, `discover_services`, `services`, `service`, `characteristic`, `read_characteristic`, `write_characteristic`, `subscribe_characteristic`, `unsubscribe_characteristic`, `read_descriptor`, `write_descriptor` |
| `Server` | `new`, `platform_server`, `add_service`, `remove_service`, `advertise`, `stop_advertising`, `is_advertising`, `set_characteristic_value`, `notify`, `requests` |
| `Uuid`, `DeviceId`, `DeviceInfo`, `ScanFilter`, `ScanResult`, `AdvertisementData`, `DeviceFilter`, `RequestDeviceOptions`, `AdvertiseOptions` | discovery types |
| `Service`, `Characteristic`, `CharacteristicProperties`, `Descriptor`, `WriteType`, `ValueNotification` | GATT types |
| `AdapterState`, `ConnectionEvent`, `GattRequest`, `GattRequestKind` | events |
| `CentralBackend`, `ServerBackend`, `BackendFuture`, `UnsupportedBackend`, `UnsupportedServer` | backend seam |
| `FakeBackend`, `FakeServerBackend`, `FakeOp`, `ServerOp` | test doubles |
| `BluetoothError`, `ErrorKind` | `kind`, `status`, `code` |
| `NativeBluetooth` and other `Native*` types | native module behind `nsh-bluetooth/native` |

## TSX

| Import | Exports |
|---|---|
| `nsh-bluetooth` | `Central` (including `requestDevice`), `Device`, `platformCentral`, `ConnectOptions`, `ScanStream`, `Server`, `platformServer` |
| `nsh-bluetooth` | `rustBackend`, `unsupportedBackend`, `CentralBackend`, `ServerBackend` |
| `nsh-bluetooth` | `parseUuid`, `scanFilterMatches` and the data types `AdapterState`, `AdvertiseOptions`, `AdvertisementData`, `Characteristic`, `CharacteristicProperties`, `ConnectionEvent`, `Descriptor`, `DeviceFilter`, `DeviceId`, `DeviceInfo`, `GattRequest`, `GattRequestKind`, `RequestDeviceOptions`, `ScanFilter`, `ScanResult`, `Service`, `Uuid`, `ValueNotification`, `WriteType` |
| `nsh-bluetooth` | `BluetoothError`, `BluetoothErrorCode`, `bluetoothError`, `asBluetoothError` |
| `nsh-bluetooth` | `createMemoryBackend`, `createMemoryServerBackend`, `MemoryCentralBackend`, `MemoryServerBackend`, `CapturedValue`, `RecordedWrite`, `FakeOp`, `ServerOp` |
| `nsh-bluetooth/rust` | `rustBackend` |
| `nsh-bluetooth/memory` | the memory backends and their types |

On the web, `requestDevice` (`request_device`) opens the browser's device chooser and is the only way to get a device; `scan`, `readRssi`, `requestMtu` and the peripheral role return `ERR_BLUETOOTH_UNSUPPORTED`.

`nsh-bluetooth/native` provides `NativeBluetooth`, including `checkPermission` and `requestPermission`.

## Error codes

All codes start with `ERR_BLUETOOTH_`: `UNSUPPORTED`, `UNAUTHORIZED`, `POWERED_OFF`, `UNKNOWN_STATE`, `RESETTING`, `STATE_CHANGE_FAILED`, `LOCATION_SERVICES_DISABLED`, `INVALID_IDENTIFIERS`, `IN_PROGRESS`, `SCAN_START_FAILED`, `CONNECT_FAILED`, `ALREADY_CONNECTED`, `DISCONNECTED`, `DEVICE_NOT_FOUND`, `DEVICE_NOT_CONNECTED`, `CANCELLED`, `TIMEOUT`, `MTU_CHANGE_FAILED`, `SERVICES_DISCOVERY_FAILED`, `SERVICES_NOT_DISCOVERED`, `SERVICE_NOT_FOUND`, `CHARACTERISTIC_WRITE_FAILED`, `CHARACTERISTIC_READ_FAILED`, `CHARACTERISTIC_NOTIFY_CHANGE_FAILED`, `CHARACTERISTIC_NOT_FOUND`, `CHARACTERISTICS_NOT_DISCOVERED`, `CHARACTERISTIC_INVALID_DATA_FORMAT`, `DESCRIPTOR_WRITE_FAILED`, `DESCRIPTOR_READ_FAILED`, `DESCRIPTOR_NOT_FOUND`, `DESCRIPTORS_NOT_DISCOVERED`, `DESCRIPTOR_WRITE_NOT_ALLOWED`, `ADVERTISE_FAILED`, `SERVER_FAILED`, `BACKEND`.

`STATE_CHANGE_FAILED`, `CHARACTERISTICS_NOT_DISCOVERED` and `DESCRIPTORS_NOT_DISCOVERED` are reserved. No call raises them today.
