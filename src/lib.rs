mod backend;
mod central;
mod error;
mod fake;
mod native;
mod peripheral;
mod platform;
mod unsupported;

use nsh_core::prelude::*;

pub use backend::{
    AdapterState, AdvertiseOptions, AdvertisementData, BackendFuture, CentralBackend,
    Characteristic, CharacteristicProperties, ConnectionEvent, Descriptor, DeviceId, DeviceInfo,
    GattRequest, GattRequestKind, ScanFilter, ScanResult, ServerBackend, Service, Uuid,
    ValueNotification, WriteType,
};
pub use central::{Central, ConnectOptions, Device, ScanStream};
pub use error::{BluetoothError, ErrorKind};
pub use fake::{FakeBackend, FakeOp, FakeServerBackend, ServerOp};
pub use native::{
    NativeAdvertiseOptions, NativeAdvertisementData, NativeBluetooth, NativeBluetoothEvent,
    NativeCharacteristic, NativeConnectOptions, NativeDescriptor, NativeDeviceInfo,
    NativeGattRequest, NativeNotification, NativeScanFilter, NativeScanResult, NativeService,
};
pub use peripheral::Server;
pub use unsupported::{UnsupportedBackend, UnsupportedServer};

#[native_module("nsh-bluetooth/native")]
fn native(registry: &mut Registry) {
    registry.class::<NativeBluetooth>();
}
