use std::{fmt, future::Future, pin::Pin};

use tokio::sync::broadcast;

use crate::error::{BluetoothError, ErrorKind};

pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AdapterState {
    Unknown,
    Unsupported,
    Unauthorized,
    PoweredOff,
    Resetting,
    On,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Uuid(String);

impl Uuid {
    pub fn parse(input: &str) -> Result<Self, BluetoothError> {
        let invalid = || BluetoothError::new(ErrorKind::InvalidIdentifiers);
        let lowered = input.to_ascii_lowercase();
        let expanded = match lowered.len() {
            4 => format!("0000{lowered}-0000-1000-8000-00805f9b34fb"),
            8 => format!("{lowered}-0000-1000-8000-00805f9b34fb"),
            _ => lowered,
        };
        let bytes = expanded.as_bytes();
        if bytes.len() != 36 {
            return Err(invalid());
        }
        for (index, byte) in bytes.iter().enumerate() {
            if matches!(index, 8 | 13 | 18 | 23) {
                if *byte != b'-' {
                    return Err(invalid());
                }
            } else if !byte.is_ascii_hexdigit() {
                return Err(invalid());
            }
        }
        Ok(Self(expanded))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceId(String);

impl DeviceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: DeviceId,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CharacteristicProperties(u16);

impl CharacteristicProperties {
    pub const BROADCAST: Self = Self(0x01);
    pub const READ: Self = Self(0x02);
    pub const WRITE_NO_RESPONSE: Self = Self(0x04);
    pub const WRITE: Self = Self(0x08);
    pub const NOTIFY: Self = Self(0x10);
    pub const INDICATE: Self = Self(0x20);
    pub const AUTHENTICATED_SIGNED_WRITES: Self = Self(0x40);
    pub const EXTENDED_PROPERTIES: Self = Self(0x80);
    pub const RELIABLE_WRITE: Self = Self(0x100);
    pub const WRITABLE_AUXILIARY: Self = Self(0x200);

    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for CharacteristicProperties {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for CharacteristicProperties {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdvertisementData {
    pub local_name: Option<String>,
    pub manufacturer_data: Option<Vec<u8>>,
    pub service_uuids: Vec<Uuid>,
    pub tx_power: Option<i8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    pub id: DeviceId,
    pub name: Option<String>,
    pub rssi: Option<i8>,
    pub advertisement: AdvertisementData,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanFilter {
    pub service_uuids: Vec<Uuid>,
    pub device_ids: Vec<DeviceId>,
}

impl ScanFilter {
    pub fn matches(&self, result: &ScanResult) -> bool {
        let service_match = self.service_uuids.is_empty()
            || self
                .service_uuids
                .iter()
                .any(|uuid| result.advertisement.service_uuids.contains(uuid));
        let device_match = self.device_ids.is_empty() || self.device_ids.contains(&result.id);
        service_match && device_match
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceFilter {
    pub service_uuids: Vec<Uuid>,
    pub name: Option<String>,
    pub name_prefix: Option<String>,
}

impl DeviceFilter {
    pub(crate) fn matches(&self, name: Option<&str>, service_uuids: &[Uuid]) -> bool {
        self.service_uuids
            .iter()
            .all(|uuid| service_uuids.contains(uuid))
            && self
                .name
                .as_deref()
                .is_none_or(|wanted| name == Some(wanted))
            && self
                .name_prefix
                .as_deref()
                .is_none_or(|prefix| name.is_some_and(|name| name.starts_with(prefix)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RequestDeviceOptions {
    pub filters: Vec<DeviceFilter>,
    pub optional_services: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub uuid: Uuid,
    pub primary: bool,
    pub characteristics: Vec<Characteristic>,
    pub included_services: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Characteristic {
    pub uuid: Uuid,
    pub service_uuid: Uuid,
    pub properties: CharacteristicProperties,
    pub descriptors: Vec<Descriptor>,
    pub value: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub uuid: Uuid,
    pub characteristic_uuid: Uuid,
    pub service_uuid: Uuid,
    pub value: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WriteType {
    WithResponse,
    WithoutResponse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueNotification {
    pub characteristic: Characteristic,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionEvent {
    Connected(DeviceId),
    Disconnected(DeviceId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GattRequest {
    pub service_uuid: Uuid,
    pub characteristic_uuid: Uuid,
    pub kind: GattRequestKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GattRequestKind {
    Read {
        offset: usize,
    },
    Write {
        offset: usize,
        data: Vec<u8>,
        with_response: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdvertiseOptions {
    pub local_name: Option<String>,
    pub service_uuids: Vec<Uuid>,
}

pub trait CentralBackend: Send + Sync {
    fn adapter_state(&self) -> BackendFuture<'_, Result<AdapterState, BluetoothError>>;

    fn state_changes(
        &self,
    ) -> BackendFuture<'_, Result<broadcast::Receiver<AdapterState>, BluetoothError>>;

    fn start_scan(
        &self,
        filter: ScanFilter,
    ) -> BackendFuture<'_, Result<broadcast::Receiver<ScanResult>, BluetoothError>>;

    fn stop_scan(&self) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn take_scan_error(&self) -> Option<BluetoothError> {
        None
    }

    fn request_device(
        &self,
        _options: RequestDeviceOptions,
    ) -> BackendFuture<'_, Result<DeviceInfo, BluetoothError>> {
        Box::pin(std::future::ready(Err(BluetoothError::new(
            ErrorKind::Unsupported,
        ))))
    }

    fn system_devices(
        &self,
        service_uuids: &[Uuid],
    ) -> BackendFuture<'_, Result<Vec<DeviceInfo>, BluetoothError>>;

    fn connect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn disconnect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn cancel_connect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
        self.disconnect(id)
    }

    fn is_connected(&self, id: &DeviceId) -> BackendFuture<'_, Result<bool, BluetoothError>>;

    fn read_rssi(&self, id: &DeviceId) -> BackendFuture<'_, Result<i8, BluetoothError>>;

    fn request_mtu(
        &self,
        id: &DeviceId,
        mtu: u16,
    ) -> BackendFuture<'_, Result<u16, BluetoothError>>;

    fn discover_services(
        &self,
        id: &DeviceId,
    ) -> BackendFuture<'_, Result<Vec<Service>, BluetoothError>>;

    fn read_characteristic(
        &self,
        id: &DeviceId,
        characteristic: &Characteristic,
    ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>>;

    fn write_characteristic(
        &self,
        id: &DeviceId,
        characteristic: &Characteristic,
        data: &[u8],
        write_type: WriteType,
    ) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn subscribe_characteristic(
        &self,
        id: &DeviceId,
        characteristic: &Characteristic,
    ) -> BackendFuture<'_, Result<broadcast::Receiver<ValueNotification>, BluetoothError>>;

    fn unsubscribe_characteristic(
        &self,
        id: &DeviceId,
        characteristic: &Characteristic,
    ) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn read_descriptor(
        &self,
        id: &DeviceId,
        descriptor: &Descriptor,
    ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>>;

    fn write_descriptor(
        &self,
        id: &DeviceId,
        descriptor: &Descriptor,
        data: &[u8],
    ) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn connection_events(
        &self,
    ) -> BackendFuture<'_, Result<broadcast::Receiver<ConnectionEvent>, BluetoothError>>;
}

pub trait ServerBackend: Send + Sync {
    fn add_service(&self, service: Service) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn remove_service(&self, uuid: Uuid) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn start_advertising(
        &self,
        options: AdvertiseOptions,
    ) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn stop_advertising(&self) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn is_advertising(&self) -> BackendFuture<'_, Result<bool, BluetoothError>>;

    fn set_characteristic_value(
        &self,
        service: Uuid,
        characteristic: Uuid,
        value: Vec<u8>,
    ) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn notify(
        &self,
        service: Uuid,
        characteristic: Uuid,
        data: &[u8],
    ) -> BackendFuture<'_, Result<(), BluetoothError>>;

    fn requests(
        &self,
    ) -> BackendFuture<'_, Result<broadcast::Receiver<GattRequest>, BluetoothError>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_parses_the_full_form_and_normalizes_case() {
        let uuid = Uuid::parse("0000180D-0000-1000-8000-00805F9B34FB").unwrap();
        assert_eq!(uuid.as_str(), "0000180d-0000-1000-8000-00805f9b34fb");
        assert_eq!(uuid.to_string(), "0000180d-0000-1000-8000-00805f9b34fb");
    }

    #[test]
    fn uuid_expands_the_short_forms() {
        let short = Uuid::parse("180D").unwrap();
        assert_eq!(short.as_str(), "0000180d-0000-1000-8000-00805f9b34fb");
        let wide = Uuid::parse("DEADBEEF").unwrap();
        assert_eq!(wide.as_str(), "deadbeef-0000-1000-8000-00805f9b34fb");
        assert_eq!(Uuid::parse("180d").unwrap(), Uuid::parse("180D").unwrap());
    }

    #[test]
    fn uuid_rejects_malformed_input() {
        for input in [
            "",
            "180",
            "180FF",
            "xyz",
            "0000180d00001000800000805f9b34fb",
            "0000180d-0000-1000-8000-00805f9b34fbX",
            "0000180d_0000_1000_8000_00805f9b34fb",
            "-0000180d-0000-1000-8000-00805f9b34fb",
        ] {
            let error = Uuid::parse(input).unwrap_err();
            assert_eq!(error.code(), "ERR_BLUETOOTH_INVALID_IDENTIFIERS", "{input}");
        }
    }

    #[test]
    fn properties_are_a_bit_set() {
        let none = CharacteristicProperties::default();
        assert!(none.is_empty());
        let read_notify = CharacteristicProperties::from_bits(0x12);
        assert!(read_notify.contains(CharacteristicProperties::READ));
        assert!(read_notify.contains(CharacteristicProperties::NOTIFY));
        assert!(!read_notify.contains(CharacteristicProperties::WRITE));
        assert!(!read_notify.is_empty());
        assert_eq!(read_notify.bits(), 0x12);
        let reliable = CharacteristicProperties::RELIABLE_WRITE;
        assert!(reliable.contains(CharacteristicProperties::RELIABLE_WRITE));
        assert!(CharacteristicProperties::from_bits(0).is_empty());
        let union = CharacteristicProperties::READ | CharacteristicProperties::NOTIFY;
        assert!(union.contains(CharacteristicProperties::READ));
        assert!(union.contains(CharacteristicProperties::NOTIFY));
        let mut combined = union;
        combined |= CharacteristicProperties::INDICATE;
        assert!(combined.contains(CharacteristicProperties::INDICATE));
        assert_eq!(combined.bits(), 0x32);
    }

    fn scan_result(id: &str, services: &[&str]) -> ScanResult {
        ScanResult {
            id: DeviceId::new(id),
            name: Some(id.to_owned()),
            rssi: Some(-42),
            advertisement: AdvertisementData {
                service_uuids: services.iter().map(|s| Uuid::parse(s).unwrap()).collect(),
                ..AdvertisementData::default()
            },
        }
    }

    #[test]
    fn an_empty_filter_matches_everything() {
        let filter = ScanFilter::default();
        assert!(filter.matches(&scan_result("a", &[])));
        assert!(filter.matches(&scan_result("b", &["180D"])));
    }

    #[test]
    fn a_filter_matches_on_any_service_or_device_but_needs_both_lists() {
        let filter = ScanFilter {
            service_uuids: vec![Uuid::parse("180D").unwrap()],
            device_ids: vec![DeviceId::new("watch")],
        };
        assert!(filter.matches(&scan_result("watch", &["180D"])));
        assert!(!filter.matches(&scan_result("watch", &["181A"])));
        assert!(!filter.matches(&scan_result("phone", &["180D"])));
        let service_only = ScanFilter {
            service_uuids: vec![Uuid::parse("180D").unwrap()],
            device_ids: Vec::new(),
        };
        assert!(service_only.matches(&scan_result("phone", &["180D"])));
        let device_only = ScanFilter {
            service_uuids: Vec::new(),
            device_ids: vec![DeviceId::new("watch")],
        };
        assert!(device_only.matches(&scan_result("watch", &[])));
    }
}
