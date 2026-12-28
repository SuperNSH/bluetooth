use std::sync::Arc;

use crate::backend::{AdapterState, CentralBackend, DeviceId, ServerBackend, Uuid};
use crate::error::ErrorKind;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn scan_stop_kind(error: i32) -> ErrorKind {
    match error {
        1 | 7 => ErrorKind::PoweredOff,
        5 | 8 => ErrorKind::Unauthorized,
        6 | 9 => ErrorKind::Unsupported,
        _ => ErrorKind::ScanStartFailed,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
struct PresentationFormat {
    format: u8,
    exponent: i8,
    unit: u16,
    namespace: u8,
    description: u16,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
enum ServedDescriptor {
    Automatic,
    UserDescription(String),
    PresentationFormat(PresentationFormat),
    Static,
}

#[cfg(any(test, target_os = "windows"))]
fn served_descriptor(uuid: &str, value: &[u8]) -> Result<ServedDescriptor, ErrorKind> {
    if crate::gatt_value::is_automatic_descriptor(uuid) {
        return Ok(ServedDescriptor::Automatic);
    }
    match uuid {
        "00002901-0000-1000-8000-00805f9b34fb" => String::from_utf8(value.to_vec())
            .map(ServedDescriptor::UserDescription)
            .map_err(|_| ErrorKind::ServerFailed),
        "00002904-0000-1000-8000-00805f9b34fb" => match value {
            &[format, exponent, unit_low, unit_high, namespace, low, high] => {
                Ok(ServedDescriptor::PresentationFormat(PresentationFormat {
                    format,
                    exponent: exponent as i8,
                    unit: u16::from_le_bytes([unit_low, unit_high]),
                    namespace,
                    description: u16::from_le_bytes([low, high]),
                }))
            }
            _ => Err(ErrorKind::ServerFailed),
        },
        _ => Ok(ServedDescriptor::Static),
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn radio_state_to_adapter_state(state: i32) -> AdapterState {
    match state {
        1 => AdapterState::On,
        2 | 3 => AdapterState::PoweredOff,
        _ => AdapterState::Unknown,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn gatt_status_to_kind(status: i32) -> Option<ErrorKind> {
    match status {
        0 => None,
        1 => Some(ErrorKind::Disconnected),
        3 => Some(ErrorKind::Unauthorized),
        _ => Some(ErrorKind::Backend),
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn winrt_error_to_kind(hresult: i32) -> ErrorKind {
    const E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
    const E_NOTFOUND: i32 = 0x8007_0490_u32 as i32;
    const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
    const E_ABORT: i32 = 0x8000_4004_u32 as i32;
    const ERROR_CANCELLED: i32 = 0x8007_04C7_u32 as i32;
    match hresult {
        E_ACCESSDENIED => ErrorKind::Unauthorized,
        E_NOTFOUND => ErrorKind::DeviceNotFound,
        E_INVALIDARG => ErrorKind::InvalidIdentifiers,
        E_ABORT | ERROR_CANCELLED => ErrorKind::Cancelled,
        _ => ErrorKind::Backend,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn device_address(id: &DeviceId) -> Option<u64> {
    let address = id.as_str().parse().ok()?;
    (0 < address && address <= 0xFFFF_FFFF_FFFF).then_some(address)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn address_device_id(address: u64) -> DeviceId {
    DeviceId::new(address.to_string())
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn uuid_to_u128(uuid: &Uuid) -> Option<u128> {
    u128::from_str_radix(&uuid.as_str().replace('-', ""), 16).ok()
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn u128_to_uuid(value: u128) -> Option<Uuid> {
    let text = format!("{value:032x}");
    let parsed = Uuid::parse(&format!(
        "{}-{}-{}-{}-{}",
        &text[0..8],
        &text[8..12],
        &text[12..16],
        &text[16..20],
        &text[20..32]
    ));
    parsed.ok()
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn i16_to_i8(value: i16) -> i8 {
    value.clamp(i8::MIN as i16, i8::MAX as i16) as i8
}

pub fn central_backend() -> Option<Arc<dyn CentralBackend>> {
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
    #[cfg(target_os = "windows")]
    {
        Some(Arc::new(native::WindowsCentral::new()))
    }
}

pub fn server_backend() -> Option<Arc<dyn ServerBackend>> {
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
    #[cfg(target_os = "windows")]
    {
        Some(Arc::new(native::WindowsServer::new()))
    }
}

#[cfg(target_os = "windows")]
mod native {
    use std::collections::HashMap;
    use std::future::IntoFuture;
    use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
    use std::time::Duration;

    use tokio::sync::{broadcast, watch};

    use super::{
        PresentationFormat, ServedDescriptor, address_device_id, device_address,
        gatt_status_to_kind, i16_to_i8, radio_state_to_adapter_state, scan_stop_kind,
        served_descriptor, u128_to_uuid, uuid_to_u128, winrt_error_to_kind,
    };

    use crate::backend::{
        AdapterState, AdvertiseOptions, AdvertisementData, BackendFuture, CentralBackend,
        Characteristic, CharacteristicProperties, ConnectionEvent, Descriptor, DeviceId,
        DeviceInfo, GattRequest, GattRequestKind, ScanFilter, ScanResult, ServerBackend, Service,
        Uuid, ValueNotification, WriteType,
    };
    use crate::error::{BluetoothError, ErrorKind};
    use crate::gatt_value::{self, write_at};

    use windows::Devices::Bluetooth::Advertisement::{
        BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementWatcherStoppedEventArgs, BluetoothLEScanningMode,
    };
    use windows::Devices::Bluetooth::GenericAttributeProfile::{
        GattCharacteristic, GattCharacteristicProperties,
        GattClientCharacteristicConfigurationDescriptorValue, GattCommunicationStatus,
        GattDescriptor, GattDeviceService, GattDeviceServicesResult, GattLocalCharacteristic,
        GattLocalCharacteristicParameters, GattLocalDescriptorParameters, GattPresentationFormat,
        GattReadRequestedEventArgs, GattServiceProvider, GattServiceProviderAdvertisementStatus,
        GattServiceProviderAdvertisementStatusChangedEventArgs,
        GattServiceProviderAdvertisingParameters, GattSession, GattValueChangedEventArgs,
        GattWriteOption, GattWriteRequestedEventArgs,
    };
    use windows::Devices::Bluetooth::{
        BluetoothAdapter, BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
    };
    use windows::Devices::Enumeration::DeviceInformation;
    use windows::Devices::Radios::Radio;
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx};
    use windows::core::{GUID, HSTRING, IInspectable};

    const CHANNEL_CAPACITY: usize = 32;
    const GATT_OP_TIMEOUT: Duration = Duration::from_secs(10);
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
    const START_TIMEOUT: Duration = Duration::from_secs(5);
    const DEFAULT_MTU: u16 = 27;
    const CCCD_SUFFIX: &str = "00002902-0000-1000-8000-00805f9b34fb";

    static APARTMENT: OnceLock<()> = OnceLock::new();

    fn init_apartment() {
        let _ = APARTMENT.get_or_init(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = CoIncrementMTAUsage();
        });
    }

    macro_rules! race {
        ($op:expr, $limit:expr) => {{
            let operation = $op;
            match tokio::time::timeout($limit, operation.clone().into_future()).await {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(error)) => Err(winrt_err(error)),
                Err(_) => {
                    let _ = operation.Cancel();
                    Err(BluetoothError::new(ErrorKind::Timeout))
                }
            }
        }};
    }

    macro_rules! request_now {
        ($op:expr) => {{
            let operation = $op;
            for _ in 0..50 {
                match operation.Status() {
                    Ok(status) if status.0 == 0 => std::thread::sleep(Duration::from_millis(2)),
                    _ => break,
                }
            }
            operation.GetResults().ok()
        }};
    }

    fn winrt_err(error: windows::core::Error) -> BluetoothError {
        let code = error.code().0;
        BluetoothError::new(winrt_error_to_kind(code)).with_status(i64::from(code))
    }

    fn gatt_err(status: i32, fallback: ErrorKind) -> BluetoothError {
        let kind = gatt_status_to_kind(status).unwrap_or(fallback);
        BluetoothError::new(kind).with_status(i64::from(status))
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn buffer_bytes(buffer: &IBuffer) -> windows::core::Result<Vec<u8>> {
        let reader = DataReader::FromBuffer(buffer)?;
        let length = reader.UnconsumedBufferLength()? as usize;
        let mut bytes = vec![0u8; length];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    }

    fn bytes_buffer(data: &[u8]) -> windows::core::Result<IBuffer> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(data)?;
        writer.DetachBuffer()
    }

    fn guid_of(uuid: &Uuid) -> Option<GUID> {
        uuid_to_u128(uuid).map(GUID::from_u128)
    }

    fn uuid_of(guid: GUID) -> Option<Uuid> {
        u128_to_uuid(guid.to_u128())
    }

    struct Shared {
        radio: Option<Radio>,
        radio_token: Option<i64>,
        scan: Option<ActiveScan>,
        scan_error: Option<BluetoothError>,
        scan_generation: u64,
        cancels: HashMap<u64, u64>,
        devices: HashMap<u64, ConnectedDevice>,
        known: HashMap<u64, KnownDevice>,
        state_tx: broadcast::Sender<AdapterState>,
        connection_tx: broadcast::Sender<ConnectionEvent>,
    }

    struct ActiveScan {
        watcher: BluetoothLEAdvertisementWatcher,
        token: i64,
        stopped_token: i64,
        generation: u64,
        results: Arc<Mutex<Option<broadcast::Sender<ScanResult>>>>,
    }

    impl Drop for ActiveScan {
        fn drop(&mut self) {
            let _ = self.watcher.RemoveStopped(self.stopped_token);
            let _ = self.watcher.Stop();
            let _ = self.watcher.RemoveReceived(self.token);
            lock(&self.results).take();
        }
    }

    struct PendingLink {
        device: Option<BluetoothLEDevice>,
        session: Option<GattSession>,
    }

    impl Drop for PendingLink {
        fn drop(&mut self) {
            if let Some(session) = self.session.take() {
                let _ = session.Close();
            }
            if let Some(device) = self.device.take() {
                let _ = device.Close();
            }
        }
    }

    async fn cached_services(device: &BluetoothLEDevice) -> Vec<Uuid> {
        let Ok(operation) = device.GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Cached)
        else {
            return Vec::new();
        };
        let Ok(result) = race!(operation, GATT_OP_TIMEOUT) else {
            return Vec::new();
        };
        service_uuids_of(&result)
    }

    fn service_uuids_of(result: &GattDeviceServicesResult) -> Vec<Uuid> {
        let mut uuids = Vec::new();
        if let Ok(view) = result.Services() {
            for index in 0..view.Size().unwrap_or(0) {
                let Ok(service) = view.GetAt(index) else {
                    continue;
                };
                if let Some(uuid) = service.Uuid().ok().and_then(uuid_of) {
                    uuids.push(uuid);
                }
            }
        }
        uuids
    }

    #[derive(Default)]
    struct KnownDevice {
        name: Option<String>,
        rssi: Option<i8>,
    }

    struct ConnectedDevice {
        device: BluetoothLEDevice,
        session: GattSession,
        connection_token: i64,
        pdu_token: i64,
        services: HashMap<Uuid, GattDeviceService>,
        characteristics: HashMap<(Uuid, Uuid), GattCharacteristic>,
        descriptors: HashMap<(Uuid, Uuid, Uuid), GattDescriptor>,
        notify: HashMap<(Uuid, Uuid), NotifySub>,
        notify_gate: Arc<tokio::sync::Mutex<()>>,
        discovered: Vec<Service>,
        mtu: u16,
    }

    struct NotifySub {
        characteristic: GattCharacteristic,
        token: i64,
        tx: broadcast::Sender<ValueNotification>,
    }

    impl Drop for NotifySub {
        fn drop(&mut self) {
            let _ = self.characteristic.RemoveValueChanged(self.token);
        }
    }

    impl Drop for ConnectedDevice {
        fn drop(&mut self) {
            self.notify.clear();
            for (_, service) in self.services.drain() {
                let _ = service.Close();
            }
            let _ = self.session.RemoveMaxPduSizeChanged(self.pdu_token);
            let _ = self
                .device
                .RemoveConnectionStatusChanged(self.connection_token);
            let _ = self.session.Close();
            let _ = self.device.Close();
        }
    }

    pub(super) struct WindowsCentral {
        shared: Arc<Mutex<Shared>>,
    }

    impl WindowsCentral {
        pub(super) fn new() -> Self {
            init_apartment();
            Self {
                shared: Arc::new(Mutex::new(Shared {
                    radio: None,
                    radio_token: None,
                    scan: None,
                    scan_error: None,
                    scan_generation: 0,
                    cancels: HashMap::new(),
                    devices: HashMap::new(),
                    known: HashMap::new(),
                    state_tx: broadcast::channel(CHANNEL_CAPACITY).0,
                    connection_tx: broadcast::channel(CHANNEL_CAPACITY).0,
                })),
            }
        }

        fn gatt_characteristic(
            &self,
            address: u64,
            characteristic: &Characteristic,
        ) -> Result<GattCharacteristic, BluetoothError> {
            let shared = lock(&self.shared);
            let entry = shared
                .devices
                .get(&address)
                .ok_or_else(|| BluetoothError::new(ErrorKind::DeviceNotConnected))?;
            entry
                .characteristics
                .get(&attribute_key(characteristic))
                .cloned()
                .ok_or_else(|| BluetoothError::new(ErrorKind::CharacteristicNotFound))
        }

        fn gatt_descriptor(
            &self,
            address: u64,
            descriptor: &Descriptor,
        ) -> Result<GattDescriptor, BluetoothError> {
            let shared = lock(&self.shared);
            let entry = shared
                .devices
                .get(&address)
                .ok_or_else(|| BluetoothError::new(ErrorKind::DeviceNotConnected))?;
            entry
                .descriptors
                .get(&(
                    descriptor.service_uuid.clone(),
                    descriptor.characteristic_uuid.clone(),
                    descriptor.uuid.clone(),
                ))
                .cloned()
                .ok_or_else(|| BluetoothError::new(ErrorKind::DescriptorNotFound))
        }
    }

    fn attribute_key(characteristic: &Characteristic) -> (Uuid, Uuid) {
        (
            characteristic.service_uuid.clone(),
            characteristic.uuid.clone(),
        )
    }

    async fn radio(shared: &Arc<Mutex<Shared>>) -> Result<Radio, BluetoothError> {
        if let Some(radio) = &lock(shared).radio {
            return Ok(radio.clone());
        }
        let adapter = race!(
            BluetoothAdapter::GetDefaultAsync().map_err(winrt_err)?,
            GATT_OP_TIMEOUT
        )?;
        let radio = race!(adapter.GetRadioAsync().map_err(winrt_err)?, GATT_OP_TIMEOUT)?;
        let weak = Arc::downgrade(shared);
        let handler = TypedEventHandler::<Radio, IInspectable>::new(move |sender, _args| {
            let Some(shared) = weak.upgrade() else {
                return Ok(());
            };
            let state = match sender.ok().and_then(|radio| radio.State()) {
                Ok(state) => radio_state_to_adapter_state(state.0),
                Err(_) => AdapterState::Unknown,
            };
            let _ = lock(&shared).state_tx.send(state);
            Ok(())
        });
        let token = radio.StateChanged(&handler).map_err(winrt_err)?;
        let mut shared = lock(shared);
        if shared.radio.is_none() {
            shared.radio_token = Some(token);
            shared.radio = Some(radio.clone());
            Ok(radio)
        } else {
            let _ = radio.RemoveStateChanged(token);
            Ok(shared.radio.as_ref().cloned().unwrap_or(radio))
        }
    }

    fn scan_result(args: &BluetoothLEAdvertisementReceivedEventArgs) -> ScanResult {
        let address = args.BluetoothAddress().unwrap_or(0);
        let mut local_name = None;
        let mut manufacturer_data = None;
        let mut service_uuids = Vec::new();
        if let Ok(advertisement) = args.Advertisement() {
            if let Ok(name) = advertisement.LocalName()
                && !name.is_empty()
            {
                local_name = Some(name.to_string());
            }
            if let Ok(sections) = advertisement.ManufacturerData()
                && sections.Size().unwrap_or(0) > 0
                && let Ok(section) = sections.GetAt(0)
                && let Ok(company) = section.CompanyId()
                && let Ok(data) = section.Data()
            {
                manufacturer_data = buffer_bytes(&data)
                    .ok()
                    .map(|data| gatt_value::manufacturer_data(company, &data));
            }
            if let Ok(uuids) = advertisement.ServiceUuids() {
                for index in 0..uuids.Size().unwrap_or(0) {
                    if let Some(uuid) = uuids.GetAt(index).ok().and_then(uuid_of) {
                        service_uuids.push(uuid);
                    }
                }
            }
        }
        ScanResult {
            id: address_device_id(address),
            name: local_name.clone(),
            rssi: args.RawSignalStrengthInDBm().ok().map(i16_to_i8),
            advertisement: AdvertisementData {
                local_name,
                manufacturer_data,
                service_uuids,
                tx_power: args
                    .TransmitPowerLevelInDBm()
                    .ok()
                    .and_then(|level| level.Value().ok())
                    .map(i16_to_i8),
            },
        }
    }

    impl CentralBackend for WindowsCentral {
        fn adapter_state(&self) -> BackendFuture<'_, Result<AdapterState, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let radio = radio(&shared).await?;
                let state = radio.State().map_err(winrt_err)?;
                Ok(radio_state_to_adapter_state(state.0))
            })
        }

        fn state_changes(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<AdapterState>, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                radio(&shared).await?;
                Ok(lock(&shared).state_tx.subscribe())
            })
        }

        fn start_scan(
            &self,
            filter: ScanFilter,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ScanResult>, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let generation = {
                    let mut shared = lock(&shared);
                    if shared.scan.is_some() {
                        return Err(BluetoothError::new(ErrorKind::InProgress));
                    }
                    shared.scan_error = None;
                    shared.scan_generation += 1;
                    shared.scan_generation
                };
                let start_failed = || BluetoothError::new(ErrorKind::ScanStartFailed);
                let watcher = BluetoothLEAdvertisementWatcher::new().map_err(|_| start_failed())?;
                watcher
                    .SetScanningMode(BluetoothLEScanningMode::Active)
                    .map_err(|_| start_failed())?;
                let (tx, receiver) = broadcast::channel(CHANNEL_CAPACITY);
                let results = Arc::new(Mutex::new(Some(tx)));
                let weak = Arc::downgrade(&shared);
                let handler_results = Arc::clone(&results);
                let handler_filter = filter.clone();
                let handler = TypedEventHandler::<
                    BluetoothLEAdvertisementWatcher,
                    BluetoothLEAdvertisementReceivedEventArgs,
                >::new(move |_sender, args| {
                    let Some(args) = args.as_ref() else {
                        return Ok(());
                    };
                    let result = scan_result(args);
                    if !handler_filter.matches(&result) {
                        return Ok(());
                    }
                    if let Some(shared) = weak.upgrade() {
                        let address = device_address(&result.id).unwrap_or(0);
                        {
                            let mut shared = lock(&shared);
                            let known = shared.known.entry(address).or_default();
                            if let Some(name) = &result.advertisement.local_name {
                                known.name = Some(name.clone());
                            }
                            known.rssi = result.rssi;
                        }
                        if let Some(tx) = lock(&handler_results).as_ref() {
                            let _ = tx.send(result);
                        }
                    }
                    Ok(())
                });
                let token = watcher.Received(&handler).map_err(|_| start_failed())?;
                let weak = Arc::downgrade(&shared);
                let stopped_handler = TypedEventHandler::<
                    BluetoothLEAdvertisementWatcher,
                    BluetoothLEAdvertisementWatcherStoppedEventArgs,
                >::new(move |_sender, args| {
                    let Some(shared) = weak.upgrade() else {
                        return Ok(());
                    };
                    let code = args
                        .as_ref()
                        .and_then(|args| args.Error().ok())
                        .map_or(4, |error| error.0);
                    let ended = {
                        let mut shared = lock(&shared);
                        if shared
                            .scan
                            .as_ref()
                            .is_some_and(|scan| scan.generation == generation)
                        {
                            shared.scan_error = Some(
                                BluetoothError::new(scan_stop_kind(code))
                                    .with_status(i64::from(code)),
                            );
                            shared.scan.take()
                        } else {
                            None
                        }
                    };
                    drop(ended);
                    Ok(())
                });
                let stopped_token = watcher
                    .Stopped(&stopped_handler)
                    .map_err(|_| start_failed())?;
                let scan = ActiveScan {
                    watcher: watcher.clone(),
                    token,
                    stopped_token,
                    generation,
                    results,
                };
                let replaced = lock(&shared).scan.replace(scan);
                drop(replaced);
                if watcher.Start().is_err() {
                    let failed = lock(&shared).scan.take();
                    drop(failed);
                    return Err(start_failed());
                }
                Ok(receiver)
            })
        }

        fn stop_scan(&self) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let scan = lock(&shared).scan.take();
                drop(scan);
                Ok(())
            })
        }

        fn take_scan_error(&self) -> Option<BluetoothError> {
            lock(&self.shared).scan_error.take()
        }

        fn system_devices(
            &self,
            service_uuids: &[Uuid],
        ) -> BackendFuture<'_, Result<Vec<DeviceInfo>, BluetoothError>> {
            let service_uuids = service_uuids.to_vec();
            Box::pin(async move {
                let selector = BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(
                    BluetoothConnectionStatus::Connected,
                )
                .map_err(winrt_err)?;
                let found = race!(
                    DeviceInformation::FindAllAsyncAqsFilter(&selector).map_err(winrt_err)?,
                    GATT_OP_TIMEOUT
                )?;
                let mut devices = Vec::new();
                for index in 0..found.Size().map_err(winrt_err)? {
                    let Ok(id) = found.GetAt(index).and_then(|information| information.Id()) else {
                        continue;
                    };
                    let Ok(operation) = BluetoothLEDevice::FromIdAsync(&id) else {
                        continue;
                    };
                    let Ok(device) = race!(operation, GATT_OP_TIMEOUT) else {
                        continue;
                    };
                    let matched = service_uuids.is_empty()
                        || cached_services(&device)
                            .await
                            .iter()
                            .any(|uuid| service_uuids.contains(uuid));
                    if matched && let Ok(address) = device.BluetoothAddress() {
                        devices.push(DeviceInfo {
                            id: address_device_id(address),
                            name: device
                                .Name()
                                .ok()
                                .map(|name| name.to_string())
                                .filter(|name| !name.is_empty()),
                        });
                    }
                    let _ = device.Close();
                }
                Ok(devices)
            })
        }

        fn connect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let cancelled = || BluetoothError::new(ErrorKind::Cancelled);
                let epoch = {
                    let shared = lock(&shared);
                    if shared.devices.contains_key(&address) {
                        return Err(BluetoothError::new(ErrorKind::AlreadyConnected));
                    }
                    shared.cancels.get(&address).copied().unwrap_or(0)
                };
                let device = race!(
                    BluetoothLEDevice::FromBluetoothAddressAsync(address).map_err(winrt_err)?,
                    CONNECT_TIMEOUT
                )?;
                let mut pending = PendingLink {
                    device: Some(device.clone()),
                    session: None,
                };
                let device_id = device.BluetoothDeviceId().map_err(winrt_err)?;
                let session = race!(
                    GattSession::FromDeviceIdAsync(&device_id).map_err(winrt_err)?,
                    CONNECT_TIMEOUT
                )?;
                pending.session = Some(session.clone());
                session.SetMaintainConnection(true).map_err(winrt_err)?;
                let probe = race!(
                    device
                        .GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)
                        .map_err(winrt_err)?,
                    CONNECT_TIMEOUT
                )?;
                let status = probe.Status().map_err(winrt_err)?;
                if status != GattCommunicationStatus::Success {
                    return Err(BluetoothError::new(ErrorKind::ConnectFailed)
                        .with_status(i64::from(status.0)));
                }

                let weak = Arc::downgrade(&shared);
                let status_handler = TypedEventHandler::<BluetoothLEDevice, IInspectable>::new(
                    move |sender, _args| {
                        let Some(shared) = weak.upgrade() else {
                            return Ok(());
                        };
                        let connected = sender.ok().is_ok_and(|device| {
                            device
                                .ConnectionStatus()
                                .is_ok_and(|status| status == BluetoothConnectionStatus::Connected)
                        });
                        if !connected {
                            let removed = {
                                let mut shared = lock(&shared);
                                let removed = shared.devices.remove(&address);
                                if removed.is_some() {
                                    let _ = shared.connection_tx.send(
                                        ConnectionEvent::Disconnected(address_device_id(address)),
                                    );
                                }
                                removed
                            };
                            drop(removed);
                        }
                        Ok(())
                    },
                );
                let connection_token = device
                    .ConnectionStatusChanged(&status_handler)
                    .map_err(winrt_err)?;

                let weak = Arc::downgrade(&shared);
                let pdu_handler =
                    TypedEventHandler::<GattSession, IInspectable>::new(move |sender, _args| {
                        let Some(shared) = weak.upgrade() else {
                            return Ok(());
                        };
                        if let Ok(size) = sender.ok().and_then(|s| s.MaxPduSize())
                            && let Some(entry) = lock(&shared).devices.get_mut(&address)
                        {
                            entry.mtu = size;
                        }
                        Ok(())
                    });
                let pdu_token = match session.MaxPduSizeChanged(&pdu_handler) {
                    Ok(token) => token,
                    Err(error) => {
                        let _ = device.RemoveConnectionStatusChanged(connection_token);
                        return Err(winrt_err(error));
                    }
                };

                let name = device
                    .Name()
                    .ok()
                    .map(|name| name.to_string())
                    .filter(|name| !name.is_empty());
                pending.device = None;
                pending.session = None;
                let link = ConnectedDevice {
                    device,
                    session,
                    connection_token,
                    pdu_token,
                    services: HashMap::new(),
                    characteristics: HashMap::new(),
                    descriptors: HashMap::new(),
                    notify: HashMap::new(),
                    notify_gate: Arc::new(tokio::sync::Mutex::new(())),
                    discovered: Vec::new(),
                    mtu: DEFAULT_MTU,
                };
                let rejected = {
                    let mut shared = lock(&shared);
                    if shared.cancels.get(&address).copied().unwrap_or(0) != epoch {
                        Some((link, Err(cancelled())))
                    } else if shared.devices.contains_key(&address) {
                        Some((link, Ok(())))
                    } else {
                        if let Some(name) = name {
                            shared.known.entry(address).or_default().name = Some(name);
                        }
                        shared.devices.insert(address, link);
                        let _ = shared
                            .connection_tx
                            .send(ConnectionEvent::Connected(address_device_id(address)));
                        None
                    }
                };
                match rejected {
                    Some((link, outcome)) => {
                        drop(link);
                        outcome
                    }
                    None => Ok(()),
                }
            })
        }

        fn disconnect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let removed = {
                    let mut shared = lock(&shared);
                    *shared.cancels.entry(address).or_default() += 1;
                    let removed = shared.devices.remove(&address);
                    if removed.is_some() {
                        let _ = shared
                            .connection_tx
                            .send(ConnectionEvent::Disconnected(address_device_id(address)));
                    }
                    removed
                };
                drop(removed);
                Ok(())
            })
        }

        fn is_connected(&self, id: &DeviceId) -> BackendFuture<'_, Result<bool, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let device = lock(&shared)
                    .devices
                    .get(&address)
                    .map(|entry| entry.device.clone());
                let Some(device) = device else {
                    return Ok(false);
                };
                match device.ConnectionStatus() {
                    Ok(status) if status == BluetoothConnectionStatus::Connected => Ok(true),
                    Ok(_) => {
                        let mut shared = lock(&shared);
                        if shared.devices.remove(&address).is_some() {
                            let _ = shared
                                .connection_tx
                                .send(ConnectionEvent::Disconnected(address_device_id(address)));
                        }
                        Ok(false)
                    }
                    Err(error) => Err(winrt_err(error)),
                }
            })
        }

        fn read_rssi(&self, id: &DeviceId) -> BackendFuture<'_, Result<i8, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                lock(&shared)
                    .known
                    .get(&address)
                    .and_then(|known| known.rssi)
                    .ok_or_else(|| BluetoothError::new(ErrorKind::DeviceNotConnected))
            })
        }

        fn request_mtu(
            &self,
            id: &DeviceId,
            _mtu: u16,
        ) -> BackendFuture<'_, Result<u16, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let session = lock(&shared)
                    .devices
                    .get(&address)
                    .map(|entry| entry.session.clone())
                    .ok_or_else(|| BluetoothError::new(ErrorKind::DeviceNotConnected))?;
                session
                    .MaxPduSize()
                    .map_err(|_| BluetoothError::new(ErrorKind::MtuChangeFailed))
            })
        }

        fn discover_services(
            &self,
            id: &DeviceId,
        ) -> BackendFuture<'_, Result<Vec<Service>, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let device = lock(&shared)
                    .devices
                    .get(&address)
                    .map(|entry| entry.device.clone())
                    .ok_or_else(|| BluetoothError::new(ErrorKind::DeviceNotConnected))?;

                let result = race!(
                    device.GetGattServicesAsync().map_err(winrt_err)?,
                    GATT_OP_TIMEOUT
                )?;
                let status = result.Status().map_err(winrt_err)?;
                if status != GattCommunicationStatus::Success {
                    return Err(gatt_err(status.0, ErrorKind::ServicesDiscoveryFailed));
                }
                let gatt_service_list = {
                    let services_view = result.Services().map_err(winrt_err)?;
                    let mut list = Vec::new();
                    for index in 0..services_view.Size().map_err(winrt_err)? {
                        list.push(services_view.GetAt(index).map_err(winrt_err)?);
                    }
                    list
                };
                let mut services = Vec::new();
                let mut gatt_services = HashMap::new();
                let mut characteristics_map = HashMap::new();
                let mut descriptors_map = HashMap::new();
                for gatt_service in gatt_service_list {
                    let Some(service_uuid) = gatt_service.Uuid().ok().and_then(uuid_of) else {
                        continue;
                    };
                    let chars_result = race!(
                        gatt_service.GetCharacteristicsAsync().map_err(winrt_err)?,
                        GATT_OP_TIMEOUT
                    )?;
                    let chars_status = chars_result.Status().map_err(winrt_err)?;
                    if chars_status != GattCommunicationStatus::Success {
                        return Err(gatt_err(chars_status.0, ErrorKind::ServicesDiscoveryFailed));
                    }
                    let gatt_characteristic_list = {
                        let chars_view = chars_result.Characteristics().map_err(winrt_err)?;
                        let mut list = Vec::new();
                        for char_index in 0..chars_view.Size().map_err(winrt_err)? {
                            list.push(chars_view.GetAt(char_index).map_err(winrt_err)?);
                        }
                        list
                    };
                    let mut characteristics = Vec::new();
                    for gatt_characteristic in gatt_characteristic_list {
                        let Some(characteristic_uuid) =
                            gatt_characteristic.Uuid().ok().and_then(uuid_of)
                        else {
                            continue;
                        };
                        let properties = gatt_characteristic
                            .CharacteristicProperties()
                            .map_err(winrt_err)?;
                        let mut descriptors = Vec::new();
                        if let Ok(operation) = gatt_characteristic.GetDescriptorsAsync()
                            && let Ok(result) = race!(operation, GATT_OP_TIMEOUT)
                            && result
                                .Status()
                                .is_ok_and(|status| status == GattCommunicationStatus::Success)
                            && let Ok(view) = result.Descriptors()
                        {
                            for desc_index in 0..view.Size().unwrap_or(0) {
                                let Ok(gatt_descriptor) = view.GetAt(desc_index) else {
                                    continue;
                                };
                                let Some(descriptor_uuid) =
                                    gatt_descriptor.Uuid().ok().and_then(uuid_of)
                                else {
                                    continue;
                                };
                                descriptors_map.insert(
                                    (
                                        service_uuid.clone(),
                                        characteristic_uuid.clone(),
                                        descriptor_uuid.clone(),
                                    ),
                                    gatt_descriptor,
                                );
                                descriptors.push(Descriptor {
                                    uuid: descriptor_uuid,
                                    characteristic_uuid: characteristic_uuid.clone(),
                                    service_uuid: service_uuid.clone(),
                                    value: None,
                                });
                            }
                        }
                        characteristics_map.insert(
                            (service_uuid.clone(), characteristic_uuid.clone()),
                            gatt_characteristic.clone(),
                        );
                        characteristics.push(Characteristic {
                            uuid: characteristic_uuid,
                            service_uuid: service_uuid.clone(),
                            properties: CharacteristicProperties::from_bits(properties.0 as u16),
                            descriptors,
                            value: None,
                        });
                    }
                    let included_services = match gatt_service.GetIncludedServicesAsync() {
                        Ok(operation) => race!(operation, GATT_OP_TIMEOUT)
                            .map(|result| service_uuids_of(&result))
                            .unwrap_or_default(),
                        Err(_) => Vec::new(),
                    };
                    gatt_services.insert(service_uuid.clone(), gatt_service);
                    services.push(Service {
                        uuid: service_uuid,
                        primary: true,
                        characteristics,
                        included_services,
                    });
                }

                let mut shared = lock(&shared);
                let Some(entry) = shared.devices.get_mut(&address) else {
                    return Err(BluetoothError::new(ErrorKind::Disconnected));
                };
                entry.services = gatt_services;
                entry.characteristics = characteristics_map;
                entry.descriptors = descriptors_map;
                entry.discovered = services.clone();
                Ok(services)
            })
        }

        fn read_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            let id = id.clone();
            let characteristic = characteristic.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let gatt = self.gatt_characteristic(address, &characteristic)?;
                let result = race!(
                    gatt.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                        .map_err(winrt_err)?,
                    GATT_OP_TIMEOUT
                )?;
                let status = result.Status().map_err(winrt_err)?;
                if status != GattCommunicationStatus::Success {
                    return Err(gatt_err(status.0, ErrorKind::CharacteristicReadFailed));
                }
                let value = result.Value().map_err(winrt_err)?;
                buffer_bytes(&value).map_err(winrt_err)
            })
        }

        fn write_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
            data: &[u8],
            write_type: WriteType,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            let characteristic = characteristic.clone();
            let data = data.to_vec();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let gatt = self.gatt_characteristic(address, &characteristic)?;
                let option = match write_type {
                    WriteType::WithResponse => GattWriteOption::WriteWithResponse,
                    WriteType::WithoutResponse => GattWriteOption::WriteWithoutResponse,
                };
                let operation = {
                    let buffer = bytes_buffer(&data).map_err(winrt_err)?;
                    gatt.WriteValueWithOptionAsync(&buffer, option)
                        .map_err(winrt_err)?
                };
                let status = race!(operation, GATT_OP_TIMEOUT)?;
                if status != GattCommunicationStatus::Success {
                    return Err(gatt_err(status.0, ErrorKind::CharacteristicWriteFailed));
                }
                Ok(())
            })
        }

        fn subscribe_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ValueNotification>, BluetoothError>>
        {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            let characteristic = characteristic.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let gatt = self.gatt_characteristic(address, &characteristic)?;
                let key = attribute_key(&characteristic);
                let notify_failed =
                    || BluetoothError::new(ErrorKind::CharacteristicNotifyChangeFailed);
                let properties = gatt.CharacteristicProperties().map_err(winrt_err)?;
                let config = if properties.0 & 0x20 != 0 {
                    GattClientCharacteristicConfigurationDescriptorValue::Indicate
                } else if properties.0 & 0x10 != 0 {
                    GattClientCharacteristicConfigurationDescriptorValue::Notify
                } else {
                    return Err(notify_failed());
                };

                let gate = {
                    let shared = lock(&shared);
                    let Some(entry) = shared.devices.get(&address) else {
                        return Err(BluetoothError::new(ErrorKind::DeviceNotConnected));
                    };
                    if let Some(sub) = entry.notify.get(&key) {
                        let tx = sub.tx.clone();
                        return Ok(tx.subscribe());
                    }
                    entry.notify_gate.clone()
                };

                let snapshot = Characteristic {
                    uuid: characteristic.uuid.clone(),
                    service_uuid: characteristic.service_uuid.clone(),
                    properties: CharacteristicProperties::from_bits(properties.0 as u16),
                    descriptors: Vec::new(),
                    value: None,
                };
                let (tx, receiver) = broadcast::channel(CHANNEL_CAPACITY);
                let handler_tx = tx.clone();
                let token = {
                    let handler =
                        TypedEventHandler::<GattCharacteristic, GattValueChangedEventArgs>::new(
                            move |_sender, args| {
                                let Some(args) = args.as_ref() else {
                                    return Ok(());
                                };
                                if let Some(value) = args
                                    .CharacteristicValue()
                                    .ok()
                                    .and_then(|b| buffer_bytes(&b).ok())
                                {
                                    let _ = handler_tx.send(ValueNotification {
                                        characteristic: snapshot.clone(),
                                        value,
                                    });
                                }
                                Ok(())
                            },
                        );
                    gatt.ValueChanged(&handler).map_err(|_| notify_failed())?
                };
                let _gate = gate.lock().await;
                let operation =
                    match gatt.WriteClientCharacteristicConfigurationDescriptorAsync(config) {
                        Ok(operation) => operation,
                        Err(error) => {
                            let _ = gatt.RemoveValueChanged(token);
                            return Err(winrt_err(error));
                        }
                    };
                let status = match race!(operation, GATT_OP_TIMEOUT) {
                    Ok(status) => status,
                    Err(error) => {
                        let _ = gatt.RemoveValueChanged(token);
                        return Err(error);
                    }
                };
                if status != GattCommunicationStatus::Success {
                    let _ = gatt.RemoveValueChanged(token);
                    return Err(gatt_err(
                        status.0,
                        ErrorKind::CharacteristicNotifyChangeFailed,
                    ));
                }
                let mut shared = lock(&shared);
                let Some(entry) = shared.devices.get_mut(&address) else {
                    let _ = gatt.RemoveValueChanged(token);
                    return Err(BluetoothError::new(ErrorKind::DeviceNotConnected));
                };
                if let Some(winner) = entry.notify.get(&key) {
                    let winner_tx = winner.tx.clone();
                    drop(shared);
                    let _ = gatt.RemoveValueChanged(token);
                    return Ok(winner_tx.subscribe());
                }
                entry.notify.insert(
                    key,
                    NotifySub {
                        characteristic: gatt,
                        token,
                        tx,
                    },
                );
                Ok(receiver)
            })
        }

        fn unsubscribe_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let id = id.clone();
            let characteristic = characteristic.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let gate = {
                    let shared = lock(&shared);
                    let Some(entry) = shared.devices.get(&address) else {
                        return Err(BluetoothError::new(ErrorKind::DeviceNotConnected));
                    };
                    entry.notify_gate.clone()
                };
                let _gate = gate.lock().await;
                let sub = {
                    let mut shared = lock(&shared);
                    let Some(entry) = shared.devices.get_mut(&address) else {
                        return Err(BluetoothError::new(ErrorKind::DeviceNotConnected));
                    };
                    entry.notify.remove(&attribute_key(&characteristic))
                };
                let Some(sub) = sub else {
                    return Ok(());
                };
                let status = race!(
                    sub.characteristic
                        .WriteClientCharacteristicConfigurationDescriptorAsync(
                            GattClientCharacteristicConfigurationDescriptorValue::None,
                        )
                        .map_err(winrt_err)?,
                    GATT_OP_TIMEOUT
                )?;
                if status != GattCommunicationStatus::Success {
                    return Err(gatt_err(
                        status.0,
                        ErrorKind::CharacteristicNotifyChangeFailed,
                    ));
                }
                Ok(())
            })
        }

        fn read_descriptor(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            let id = id.clone();
            let descriptor = descriptor.clone();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let gatt = self.gatt_descriptor(address, &descriptor)?;
                let result = race!(
                    gatt.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                        .map_err(winrt_err)?,
                    GATT_OP_TIMEOUT
                )?;
                let status = result.Status().map_err(winrt_err)?;
                if status != GattCommunicationStatus::Success {
                    return Err(gatt_err(status.0, ErrorKind::DescriptorReadFailed));
                }
                let value = result.Value().map_err(winrt_err)?;
                buffer_bytes(&value).map_err(winrt_err)
            })
        }

        fn write_descriptor(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
            data: &[u8],
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            let descriptor = descriptor.clone();
            let data = data.to_vec();
            Box::pin(async move {
                let Some(address) = device_address(&id) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                if descriptor.uuid.as_str().ends_with(CCCD_SUFFIX) {
                    return Err(BluetoothError::new(ErrorKind::DescriptorWriteNotAllowed));
                }
                let gatt = self.gatt_descriptor(address, &descriptor)?;
                let operation = {
                    let buffer = bytes_buffer(&data).map_err(winrt_err)?;
                    gatt.WriteValueAsync(&buffer).map_err(winrt_err)?
                };
                let status = race!(operation, GATT_OP_TIMEOUT)?;
                if status != GattCommunicationStatus::Success {
                    return Err(gatt_err(status.0, ErrorKind::DescriptorWriteFailed));
                }
                Ok(())
            })
        }

        fn connection_events(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ConnectionEvent>, BluetoothError>>
        {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move { Ok(lock(&shared).connection_tx.subscribe()) })
        }
    }

    impl Drop for WindowsCentral {
        fn drop(&mut self) {
            let mut shared = lock(&self.shared);
            shared.scan.take();
            shared.devices.clear();
            if let (Some(radio), Some(token)) = (shared.radio.clone(), shared.radio_token.take()) {
                let _ = radio.RemoveStateChanged(token);
            }
        }
    }

    struct ServerShared {
        services: HashMap<Uuid, ServedService>,
        advertising: bool,
        status_tx: watch::Sender<u64>,
        requests_tx: broadcast::Sender<GattRequest>,
    }

    struct ServedService {
        provider: GattServiceProvider,
        status_token: i64,
        status: i32,
        advertised: bool,
        characteristics: HashMap<Uuid, LocalCharacteristic>,
    }

    impl Drop for ServedService {
        fn drop(&mut self) {
            let _ = self.provider.StopAdvertising();
            let _ = self
                .provider
                .RemoveAdvertisementStatusChanged(self.status_token);
        }
    }

    struct LocalCharacteristic {
        characteristic: GattLocalCharacteristic,
        read_token: i64,
        write_token: i64,
        value: Vec<u8>,
    }

    impl Drop for LocalCharacteristic {
        fn drop(&mut self) {
            let _ = self.characteristic.RemoveReadRequested(self.read_token);
            let _ = self.characteristic.RemoveWriteRequested(self.write_token);
        }
    }

    pub(super) struct WindowsServer {
        shared: Arc<Mutex<ServerShared>>,
    }

    fn build_local_characteristic(
        shared: &Arc<Mutex<ServerShared>>,
        service_uuid: Uuid,
        characteristic_uuid: Uuid,
        characteristic: GattLocalCharacteristic,
        value: Vec<u8>,
    ) -> Result<LocalCharacteristic, BluetoothError> {
        let weak = Arc::downgrade(shared);
        let write_service_uuid = service_uuid.clone();
        let write_characteristic_uuid = characteristic_uuid.clone();
        let read_handler =
            TypedEventHandler::<GattLocalCharacteristic, GattReadRequestedEventArgs>::new(
                move |_sender, args| {
                    let Some(shared) = weak.upgrade() else {
                        return Ok(());
                    };
                    let Some(args) = args.as_ref() else {
                        return Ok(());
                    };
                    let deferral = args.GetDeferral().ok();
                    let Some(request) = (match args.GetRequestAsync() {
                        Ok(operation) => request_now!(operation),
                        Err(_) => None,
                    }) else {
                        if let Some(deferral) = &deferral {
                            let _ = deferral.Complete();
                        }
                        return Ok(());
                    };
                    let offset = request.Offset().unwrap_or(0) as usize;
                    let value = lock(&shared)
                        .services
                        .get(&service_uuid)
                        .and_then(|service| service.characteristics.get(&characteristic_uuid))
                        .map(|local| local.value.clone())
                        .unwrap_or_default();
                    let _ = lock(&shared).requests_tx.send(GattRequest {
                        service_uuid: service_uuid.clone(),
                        characteristic_uuid: characteristic_uuid.clone(),
                        kind: GattRequestKind::Read { offset },
                    });
                    if offset > value.len() {
                        let _ = request.RespondWithProtocolError(0x07);
                    } else if let Ok(buffer) = bytes_buffer(&value[offset..]) {
                        let _ = request.RespondWithValue(&buffer);
                    } else {
                        let _ = request.RespondWithProtocolError(0x02);
                    }
                    if let Some(deferral) = &deferral {
                        let _ = deferral.Complete();
                    }
                    Ok(())
                },
            );
        let read_token = characteristic
            .ReadRequested(&read_handler)
            .map_err(winrt_err)?;

        let weak = Arc::downgrade(shared);
        let write_handler =
            TypedEventHandler::<GattLocalCharacteristic, GattWriteRequestedEventArgs>::new(
                move |_sender, args| {
                    let Some(shared) = weak.upgrade() else {
                        return Ok(());
                    };
                    let Some(args) = args.as_ref() else {
                        return Ok(());
                    };
                    let deferral = args.GetDeferral().ok();
                    let Some(request) = (match args.GetRequestAsync() {
                        Ok(operation) => request_now!(operation),
                        Err(_) => None,
                    }) else {
                        if let Some(deferral) = &deferral {
                            let _ = deferral.Complete();
                        }
                        return Ok(());
                    };
                    let offset = request.Offset().unwrap_or(0) as usize;
                    let with_response = request
                        .Option()
                        .is_ok_and(|option| option == GattWriteOption::WriteWithResponse);
                    let data = request
                        .Value()
                        .ok()
                        .and_then(|buffer| buffer_bytes(&buffer).ok())
                        .unwrap_or_default();
                    let fits = {
                        let mut shared = lock(&shared);
                        let fits = shared
                            .services
                            .get_mut(&write_service_uuid)
                            .and_then(|service| {
                                service.characteristics.get_mut(&write_characteristic_uuid)
                            })
                            .is_none_or(|local| write_at(&mut local.value, offset, &data));
                        if fits {
                            let _ = shared.requests_tx.send(GattRequest {
                                service_uuid: write_service_uuid.clone(),
                                characteristic_uuid: write_characteristic_uuid.clone(),
                                kind: GattRequestKind::Write {
                                    offset,
                                    data,
                                    with_response,
                                },
                            });
                        }
                        fits
                    };
                    if !fits {
                        let _ = request.RespondWithProtocolError(0x07);
                    } else if with_response {
                        let _ = request.Respond();
                    }
                    if let Some(deferral) = &deferral {
                        let _ = deferral.Complete();
                    }
                    Ok(())
                },
            );
        let write_token = characteristic
            .WriteRequested(&write_handler)
            .map_err(winrt_err)?;

        Ok(LocalCharacteristic {
            characteristic,
            read_token,
            write_token,
            value,
        })
    }

    fn presentation_format(
        format: PresentationFormat,
    ) -> windows::core::Result<GattPresentationFormat> {
        GattPresentationFormat::FromParts(
            format.format,
            i32::from(format.exponent),
            format.unit,
            format.namespace,
            format.description,
        )
    }

    fn stop_all(shared: &Arc<Mutex<ServerShared>>) {
        let providers = {
            let mut shared = lock(shared);
            shared.advertising = false;
            shared
                .services
                .values_mut()
                .map(|served| {
                    served.advertised = false;
                    served.provider.clone()
                })
                .collect::<Vec<_>>()
        };
        for provider in providers {
            let _ = provider.StopAdvertising();
        }
    }

    impl WindowsServer {
        pub(super) fn new() -> Self {
            init_apartment();
            Self {
                shared: Arc::new(Mutex::new(ServerShared {
                    services: HashMap::new(),
                    advertising: false,
                    status_tx: watch::channel(0u64).0,
                    requests_tx: broadcast::channel(CHANNEL_CAPACITY).0,
                })),
            }
        }
    }

    impl ServerBackend for WindowsServer {
        fn add_service(&self, service: Service) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let server_failed = || BluetoothError::new(ErrorKind::ServerFailed);
                if lock(&shared).services.contains_key(&service.uuid) {
                    return Err(server_failed());
                }
                if !service.primary || !service.included_services.is_empty() {
                    return Err(BluetoothError::new(ErrorKind::Unsupported));
                }
                let Some(service_guid) = guid_of(&service.uuid) else {
                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                };
                let result = race!(
                    GattServiceProvider::CreateAsync(service_guid).map_err(winrt_err)?,
                    GATT_OP_TIMEOUT
                )?;
                let error = result.Error().map_err(winrt_err)?;
                if error.0 != 0 {
                    return Err(server_failed().with_status(i64::from(error.0)));
                }
                let provider = result.ServiceProvider().map_err(winrt_err)?;
                let local_service = provider.Service().map_err(winrt_err)?;

                let mut characteristics = HashMap::new();
                for spec in &service.characteristics {
                    let Some(char_guid) = guid_of(&spec.uuid) else {
                        return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                    };
                    let parameters = GattLocalCharacteristicParameters::new().map_err(winrt_err)?;
                    parameters
                        .SetCharacteristicProperties(GattCharacteristicProperties(
                            spec.properties.bits() as u32,
                        ))
                        .map_err(winrt_err)?;
                    let mut others = Vec::new();
                    for descriptor in &spec.descriptors {
                        let value = descriptor.value.clone().unwrap_or_default();
                        match served_descriptor(descriptor.uuid.as_str(), &value)
                            .map_err(BluetoothError::new)?
                        {
                            ServedDescriptor::Automatic => {}
                            ServedDescriptor::UserDescription(text) => parameters
                                .SetUserDescription(&HSTRING::from(text.as_str()))
                                .map_err(winrt_err)?,
                            ServedDescriptor::PresentationFormat(format) => {
                                let format = presentation_format(format).map_err(winrt_err)?;
                                parameters
                                    .PresentationFormats()
                                    .and_then(|formats| formats.Append(&format))
                                    .map_err(winrt_err)?;
                            }
                            ServedDescriptor::Static => {
                                let Some(guid) = guid_of(&descriptor.uuid) else {
                                    return Err(BluetoothError::new(ErrorKind::InvalidIdentifiers));
                                };
                                others.push((guid, value));
                            }
                        }
                    }
                    let char_result = race!(
                        local_service
                            .CreateCharacteristicAsync(char_guid, &parameters)
                            .map_err(winrt_err)?,
                        GATT_OP_TIMEOUT
                    )?;
                    let error = char_result.Error().map_err(winrt_err)?;
                    if error.0 != 0 {
                        return Err(server_failed().with_status(i64::from(error.0)));
                    }
                    let characteristic = char_result.Characteristic().map_err(winrt_err)?;
                    for (guid, value) in others {
                        let operation = {
                            let parameters =
                                GattLocalDescriptorParameters::new().map_err(winrt_err)?;
                            let buffer = bytes_buffer(&value).map_err(winrt_err)?;
                            parameters.SetStaticValue(&buffer).map_err(winrt_err)?;
                            characteristic
                                .CreateDescriptorAsync(guid, &parameters)
                                .map_err(winrt_err)?
                        };
                        let created = race!(operation, GATT_OP_TIMEOUT)?;
                        let error = created.Error().map_err(winrt_err)?;
                        if error.0 != 0 {
                            return Err(server_failed().with_status(i64::from(error.0)));
                        }
                    }
                    let local = build_local_characteristic(
                        &shared,
                        service.uuid.clone(),
                        spec.uuid.clone(),
                        characteristic,
                        spec.value.clone().unwrap_or_default(),
                    )?;
                    characteristics.insert(spec.uuid.clone(), local);
                }

                let weak = Arc::downgrade(&shared);
                let status_service_uuid = service.uuid.clone();
                let status_handler = TypedEventHandler::<
                    GattServiceProvider,
                    GattServiceProviderAdvertisementStatusChangedEventArgs,
                >::new(move |_sender, args| {
                    let Some(shared) = weak.upgrade() else {
                        return Ok(());
                    };
                    let status = args
                        .ok()
                        .and_then(|args| args.Status())
                        .map(|status| status.0)
                        .unwrap_or(-1);
                    {
                        let mut shared = lock(&shared);
                        if let Some(served) = shared.services.get_mut(&status_service_uuid) {
                            served.status = status;
                        }
                        shared.status_tx.send_modify(|version| *version += 1);
                    }
                    Ok(())
                });
                let status_token = provider
                    .AdvertisementStatusChanged(&status_handler)
                    .map_err(winrt_err)?;

                lock(&shared).services.insert(
                    service.uuid.clone(),
                    ServedService {
                        status: provider
                            .AdvertisementStatus()
                            .map(|status| status.0)
                            .unwrap_or(0),
                        advertised: false,
                        provider,
                        status_token,
                        characteristics,
                    },
                );
                Ok(())
            })
        }

        fn remove_service(&self, uuid: Uuid) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let removed = lock(&shared).services.remove(&uuid);
                drop(removed);
                Ok(())
            })
        }

        fn start_advertising(
            &self,
            options: AdvertiseOptions,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let advertise_failed = || BluetoothError::new(ErrorKind::AdvertiseFailed);
                let providers = {
                    let mut shared = lock(&shared);
                    if shared.advertising {
                        return Err(BluetoothError::new(ErrorKind::InProgress));
                    }
                    if options
                        .service_uuids
                        .iter()
                        .any(|uuid| !shared.services.contains_key(uuid))
                    {
                        return Err(advertise_failed());
                    }
                    let providers = shared
                        .services
                        .iter_mut()
                        .filter(|(uuid, _)| {
                            options.service_uuids.is_empty() || options.service_uuids.contains(uuid)
                        })
                        .map(|(_, served)| {
                            served.advertised = true;
                            served.status = GattServiceProviderAdvertisementStatus::Created.0;
                            served.provider.clone()
                        })
                        .collect::<Vec<_>>();
                    if providers.is_empty() {
                        return Err(advertise_failed());
                    }
                    shared.advertising = true;
                    providers
                };
                let parameters = match GattServiceProviderAdvertisingParameters::new() {
                    Ok(parameters) => parameters,
                    Err(error) => {
                        stop_all(&shared);
                        return Err(winrt_err(error));
                    }
                };
                let _ = parameters.SetIsConnectable(true);
                let _ = parameters.SetIsDiscoverable(true);
                for provider in &providers {
                    if provider
                        .StartAdvertisingWithParameters(&parameters)
                        .is_err()
                    {
                        stop_all(&shared);
                        return Err(advertise_failed());
                    }
                }

                let provider_started = GattServiceProviderAdvertisementStatus::Started.0;
                let provider_partial =
                    GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData.0;
                let provider_aborted = GattServiceProviderAdvertisementStatus::Aborted.0;
                let started = tokio::time::timeout(START_TIMEOUT, async {
                    let mut version = lock(&shared).status_tx.subscribe();
                    loop {
                        {
                            let shared = lock(&shared);
                            let mut all_started = true;
                            for served in shared.services.values().filter(|s| s.advertised) {
                                if served.status == provider_aborted {
                                    return false;
                                }
                                if served.status != provider_started
                                    && served.status != provider_partial
                                {
                                    all_started = false;
                                }
                            }
                            if all_started {
                                return true;
                            }
                        }
                        let _ = version.changed().await;
                    }
                })
                .await
                .unwrap_or(false);
                if !started {
                    stop_all(&shared);
                    return Err(advertise_failed());
                }
                Ok(())
            })
        }

        fn stop_advertising(&self) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                stop_all(&shared);
                Ok(())
            })
        }

        fn is_advertising(&self) -> BackendFuture<'_, Result<bool, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let lost = {
                    let shared = lock(&shared);
                    let stopped = GattServiceProviderAdvertisementStatus::Stopped.0;
                    let aborted = GattServiceProviderAdvertisementStatus::Aborted.0;
                    let mut advertised = shared.services.values().filter(|s| s.advertised);
                    shared.advertising
                        && (advertised.clone().next().is_none()
                            || advertised.any(|s| s.status == stopped || s.status == aborted))
                };
                if lost {
                    stop_all(&shared);
                }
                Ok(lock(&shared).advertising)
            })
        }

        fn set_characteristic_value(
            &self,
            service: Uuid,
            characteristic: Uuid,
            value: Vec<u8>,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move {
                let mut shared = lock(&shared);
                let Some(served) = shared.services.get_mut(&service) else {
                    return Err(BluetoothError::new(ErrorKind::ServiceNotFound));
                };
                let Some(local) = served.characteristics.get_mut(&characteristic) else {
                    return Err(BluetoothError::new(ErrorKind::CharacteristicNotFound));
                };
                local.value = value;
                Ok(())
            })
        }

        fn notify(
            &self,
            service: Uuid,
            characteristic: Uuid,
            data: &[u8],
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            let data = data.to_vec();
            Box::pin(async move {
                let no_subscriber =
                    || BluetoothError::new(ErrorKind::CharacteristicNotifyChangeFailed);
                let gatt = {
                    let shared = lock(&shared);
                    let served = shared
                        .services
                        .get(&service)
                        .ok_or_else(|| BluetoothError::new(ErrorKind::ServiceNotFound))?;
                    served
                        .characteristics
                        .get(&characteristic)
                        .map(|local| local.characteristic.clone())
                        .ok_or_else(|| BluetoothError::new(ErrorKind::CharacteristicNotFound))?
                };
                if gatt
                    .SubscribedClients()
                    .map_err(|_| no_subscriber())?
                    .Size()
                    .map_err(|_| no_subscriber())?
                    == 0
                {
                    return Err(no_subscriber());
                }
                let operation = {
                    let buffer = bytes_buffer(&data).map_err(winrt_err)?;
                    gatt.NotifyValueAsync(&buffer).map_err(winrt_err)?
                };
                race!(operation, GATT_OP_TIMEOUT)?;
                Ok(())
            })
        }

        fn requests(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<GattRequest>, BluetoothError>> {
            let shared = Arc::clone(&self.shared);
            Box::pin(async move { Ok(lock(&shared).requests_tx.subscribe()) })
        }
    }

    impl Drop for WindowsServer {
        fn drop(&mut self) {
            stop_all(&self.shared);
            lock(&self.shared).services.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_scan_says_why() {
        assert_eq!(scan_stop_kind(1), ErrorKind::PoweredOff);
        assert_eq!(scan_stop_kind(5), ErrorKind::Unauthorized);
        assert_eq!(scan_stop_kind(6), ErrorKind::Unsupported);
        assert_eq!(scan_stop_kind(4), ErrorKind::ScanStartFailed);
    }

    #[test]
    fn served_descriptors_use_the_form_windows_accepts() {
        let uuid = |short| Uuid::parse(short).unwrap().as_str().to_owned();
        assert_eq!(
            served_descriptor(&uuid("2902"), b""),
            Ok(ServedDescriptor::Automatic)
        );
        assert_eq!(
            served_descriptor(&uuid("2901"), b"Rate"),
            Ok(ServedDescriptor::UserDescription("Rate".to_owned()))
        );
        assert_eq!(
            served_descriptor(&uuid("2904"), &[4, 0xFE, 0x27, 0x27, 1, 2, 0]),
            Ok(ServedDescriptor::PresentationFormat(PresentationFormat {
                format: 4,
                exponent: -2,
                unit: 0x2727,
                namespace: 1,
                description: 2,
            }))
        );
        assert_eq!(
            served_descriptor(&uuid("2904"), b"short"),
            Err(ErrorKind::ServerFailed)
        );
        assert_eq!(
            served_descriptor(&uuid("2908"), &[1]),
            Ok(ServedDescriptor::Static)
        );
    }

    #[test]
    fn radio_states_map_to_adapter_states() {
        assert_eq!(radio_state_to_adapter_state(1), AdapterState::On);
        assert_eq!(radio_state_to_adapter_state(2), AdapterState::PoweredOff);
        assert_eq!(radio_state_to_adapter_state(3), AdapterState::PoweredOff);
        assert_eq!(radio_state_to_adapter_state(0), AdapterState::Unknown);
        assert_eq!(radio_state_to_adapter_state(99), AdapterState::Unknown);
    }

    #[test]
    fn gatt_statuses_map_to_kinds_and_success_is_none() {
        assert_eq!(gatt_status_to_kind(0), None);
        assert_eq!(gatt_status_to_kind(1), Some(ErrorKind::Disconnected));
        assert_eq!(gatt_status_to_kind(2), Some(ErrorKind::Backend));
        assert_eq!(gatt_status_to_kind(3), Some(ErrorKind::Unauthorized));
        assert_eq!(gatt_status_to_kind(9), Some(ErrorKind::Backend));
    }

    #[test]
    fn known_hresults_map_to_kinds_and_the_rest_to_backend() {
        assert_eq!(
            winrt_error_to_kind(0x8007_0005_u32 as i32),
            ErrorKind::Unauthorized
        );
        assert_eq!(
            winrt_error_to_kind(0x8007_0490_u32 as i32),
            ErrorKind::DeviceNotFound
        );
        assert_eq!(
            winrt_error_to_kind(0x8007_0057_u32 as i32),
            ErrorKind::InvalidIdentifiers
        );
        assert_eq!(
            winrt_error_to_kind(0x8000_4004_u32 as i32),
            ErrorKind::Cancelled
        );
        assert_eq!(
            winrt_error_to_kind(0x8007_04C7_u32 as i32),
            ErrorKind::Cancelled
        );
        assert_eq!(
            winrt_error_to_kind(0x8000_4008_u32 as i32),
            ErrorKind::Backend
        );
        assert_eq!(winrt_error_to_kind(0), ErrorKind::Backend);
    }

    #[test]
    fn the_device_id_round_trips_a_bluetooth_address() {
        let address = 0x0011_2233_4455_u64;
        assert_eq!(device_address(&address_device_id(address)), Some(address));
        assert_eq!(device_address(&DeviceId::new("watch")), None);
        assert_eq!(device_address(&address_device_id(0)), None);
        assert_eq!(device_address(&DeviceId::new("281474976710656")), None);
    }

    #[test]
    fn uuids_round_trip_through_their_128_bit_form() {
        let short = Uuid::parse("180D").unwrap();
        let round = u128_to_uuid(uuid_to_u128(&short).unwrap()).unwrap();
        assert_eq!(round, short);
        let full = Uuid::parse("10B201FF-5B3B-45A1-9508-CF3EFCD7BBAF").unwrap();
        let round = u128_to_uuid(uuid_to_u128(&full).unwrap()).unwrap();
        assert_eq!(round, full);
    }

    #[test]
    fn signal_strengths_clamp_into_i8() {
        assert_eq!(i16_to_i8(-42), -42);
        assert_eq!(i16_to_i8(-200), -128);
        assert_eq!(i16_to_i8(200), 127);
        assert_eq!(i16_to_i8(0), 0);
    }
}
