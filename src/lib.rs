mod android_permissions;
mod backend;
mod central;
mod clock;
mod error;
mod fake;
mod gatt_value;
mod native;
mod peripheral;
mod platform;
mod unsupported;

use nsh_core::prelude::*;

pub use backend::{
    AdapterState, AdvertiseOptions, AdvertisementData, BackendFuture, CentralBackend,
    Characteristic, CharacteristicProperties, ConnectionEvent, Descriptor, DeviceFilter, DeviceId,
    DeviceInfo, GattRequest, GattRequestKind, RequestDeviceOptions, ScanFilter, ScanResult,
    ServerBackend, Service, Uuid, ValueNotification, WriteType,
};
pub use central::{Central, ConnectOptions, Device, ScanStream};
pub use error::{BluetoothError, ErrorKind};
pub use fake::{FakeBackend, FakeOp, FakeServerBackend, ServerOp};
pub use native::{
    NativeAdvertiseOptions, NativeAdvertisementData, NativeBluetooth, NativeBluetoothEvent,
    NativeCharacteristic, NativeConnectOptions, NativeDescriptor, NativeDeviceFilter,
    NativeDeviceInfo, NativeGattRequest, NativeNotification, NativeRequestDeviceOptions,
    NativeScanFilter, NativeScanResult, NativeService,
};
pub use peripheral::Server;
pub use unsupported::{UnsupportedBackend, UnsupportedServer};

#[native_module("nsh-bluetooth/native")]
fn native(registry: &mut Registry) {
    registry.class::<NativeBluetooth>();
}
