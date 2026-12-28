use std::sync::Arc;

use crate::backend::{AdapterState, CentralBackend, CharacteristicProperties, ServerBackend};
use crate::error::ErrorKind;
use crate::gatt_value::manufacturer_data;

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bluez_error_to_kind(name: &str) -> Option<ErrorKind> {
    let name = name.strip_prefix("org.bluez.Error.").unwrap_or(name);
    match name {
        "AlreadyConnected" => Some(ErrorKind::AlreadyConnected),
        "AlreadyExists" => Some(ErrorKind::ServerFailed),
        "AuthenticationCanceled"
        | "AuthenticationFailed"
        | "AuthenticationRejected"
        | "AuthenticationTimeout"
        | "NotAuthorized" => Some(ErrorKind::Unauthorized),
        "ConnectionAttemptFailed" => Some(ErrorKind::ConnectFailed),
        "DoesNotExist" | "NotFound" => Some(ErrorKind::DeviceNotFound),
        "InProgress" => Some(ErrorKind::InProgress),
        "InvalidArguments" | "InvalidLength" | "InvalidOffset" => {
            Some(ErrorKind::InvalidIdentifiers)
        }
        "NotAvailable" | "NotSupported" => Some(ErrorKind::Unsupported),
        "NotReady" => Some(ErrorKind::PoweredOff),
        "ServicesUnresolved" => Some(ErrorKind::ServicesDiscoveryFailed),
        "NotificationSessionStopped" => Some(ErrorKind::CharacteristicNotifyChangeFailed),
        "IndicationUnconfirmed" => Some(ErrorKind::Timeout),
        _ => None,
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn dbus_error_means_no_bluez(name: &str) -> bool {
    matches!(
        name,
        "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.systemd1.NoSuchUnit"
            | "org.freedesktop.systemd1.UnitMasked"
    ) || name.starts_with("org.freedesktop.DBus.Error.Spawn.")
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bluez_powered_to_adapter_state(powered: bool) -> AdapterState {
    if powered {
        AdapterState::On
    } else {
        AdapterState::PoweredOff
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn bluez_flags_to_properties(flags: &[(&str, bool)]) -> CharacteristicProperties {
    let mut bits = 0u16;
    for (name, set) in flags {
        if !set {
            continue;
        }
        bits |= match *name {
            "broadcast" => 0x01,
            "read" => 0x02,
            "write-without-response" => 0x04,
            "write" => 0x08,
            "notify" => 0x10,
            "indicate" => 0x20,
            "authenticated-signed-writes" => 0x40,
            "extended-properties" => 0x80,
            "reliable-write" => 0x100,
            "writable-auxiliaries" => 0x200,
            _ => 0,
        };
    }
    CharacteristicProperties::from_bits(bits)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn manufacturer_data_to_bytes(entries: &[(u16, Vec<u8>)]) -> Option<Vec<u8>> {
    if entries.is_empty() {
        return None;
    }
    let mut sorted: Vec<&(u16, Vec<u8>)> = entries.iter().collect();
    sorted.sort_by_key(|(id, _)| *id);
    Some(
        sorted
            .into_iter()
            .flat_map(|(id, data)| manufacturer_data(*id, data))
            .collect(),
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn clamp_dbm(value: i16) -> i8 {
    value.clamp(-128, 127) as i8
}

pub fn central_backend() -> Option<Arc<dyn CentralBackend>> {
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(native::LinuxCentral::new()))
    }
}

pub fn server_backend() -> Option<Arc<dyn ServerBackend>> {
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(native::LinuxServer::new()))
    }
}

#[cfg(target_os = "linux")]
mod native {
    use std::{
        collections::{BTreeSet, HashMap, HashSet, hash_map::Entry},
        future::{Future, ready},
        sync::{Arc, Mutex, PoisonError},
        time::Duration,
    };

    use bluer::{
        Adapter, AdapterEvent, AdapterProperty, Address, DeviceEvent, DeviceProperty,
        DiscoveryFilter, DiscoveryTransport, Error as BluezError, ErrorKind as BluezErrorKind,
        InternalErrorKind, Session,
        adv::{Advertisement, AdvertisementHandle, Type as AdvertisementType},
        gatt::{
            WriteOp,
            local::{
                Application, ApplicationHandle, Characteristic as LocalCharacteristic,
                CharacteristicNotifier, CharacteristicNotify, CharacteristicNotifyMethod,
                CharacteristicRead, CharacteristicWrite, CharacteristicWriteMethod,
                Descriptor as LocalDescriptor, DescriptorRead, ReqError, Service as LocalService,
            },
            remote::{
                Characteristic as RemoteCharacteristic, CharacteristicWriteRequest,
                Descriptor as RemoteDescriptor,
            },
        },
    };
    use futures::StreamExt;
    use tokio::{
        sync::{Mutex as AsyncMutex, OnceCell, broadcast, mpsc},
        task::JoinHandle,
        time::{sleep, timeout},
    };

    use super::{
        bluez_error_to_kind, bluez_flags_to_properties, bluez_powered_to_adapter_state, clamp_dbm,
        dbus_error_means_no_bluez, manufacturer_data_to_bytes,
    };
    use crate::backend::{
        AdapterState, AdvertiseOptions, AdvertisementData, BackendFuture, CentralBackend,
        Characteristic, CharacteristicProperties, ConnectionEvent, Descriptor, DeviceId,
        DeviceInfo, GattRequest, GattRequestKind, ScanFilter, ScanResult, ServerBackend, Service,
        Uuid, ValueNotification, WriteType,
    };
    use crate::error::{BluetoothError, ErrorKind};
    use crate::gatt_value::{is_automatic_descriptor, write_at};

    const OP_TIMEOUT: Duration = Duration::from_secs(30);
    const NOTIFY_POLL_INTERVAL: Duration = Duration::from_millis(500);
    const CHANNEL_CAPACITY: usize = 32;

    type ValueMap = Arc<Mutex<HashMap<(Uuid, Uuid), Vec<u8>>>>;
    type CharacteristicKey = (Uuid, Uuid);
    type DescriptorKey = (Uuid, Uuid, Uuid);
    type Subscriptions = Arc<Mutex<HashMap<(String, Uuid, Uuid), Subscription>>>;
    type NotifierEntry = Arc<AsyncMutex<Option<CharacteristicNotifier>>>;

    fn error_name(error: &BluezError) -> String {
        match &error.kind {
            BluezErrorKind::Internal(InternalErrorKind::DBus(name)) => name.clone(),
            kind => format!("{kind:?}"),
        }
    }

    fn bluez<T>(result: Result<T, BluezError>, fallback: ErrorKind) -> Result<T, BluetoothError> {
        match result {
            Ok(value) => Ok(value),
            Err(error) => match bluez_error_to_kind(&error_name(&error)) {
                Some(kind) => Err(BluetoothError::new(kind)),
                None => Err(BluetoothError::new(fallback)),
            },
        }
    }

    async fn raced<T, F>(future: F) -> Result<T, BluetoothError>
    where
        F: Future<Output = Result<T, BluetoothError>>,
    {
        match timeout(OP_TIMEOUT, future).await {
            Ok(outcome) => outcome,
            Err(_) => Err(BluetoothError::new(ErrorKind::Timeout)),
        }
    }

    fn to_bluer_uuid(uuid: &Uuid) -> Result<bluer::Uuid, BluetoothError> {
        bluer::Uuid::parse_str(uuid.as_str())
            .map_err(|_| BluetoothError::new(ErrorKind::InvalidIdentifiers))
    }

    fn to_our_uuid(uuid: &bluer::Uuid) -> Result<Uuid, BluetoothError> {
        Uuid::parse(&uuid.to_string())
            .map_err(|_| BluetoothError::new(ErrorKind::InvalidIdentifiers))
    }

    async fn default_adapter(cell: &OnceCell<Adapter>) -> Result<Adapter, BluetoothError> {
        cell.get_or_try_init(|| async {
            let session = Session::new()
                .await
                .map_err(|_| BluetoothError::new(ErrorKind::Unsupported))?;
            match session.default_adapter().await {
                Ok(adapter) => Ok(adapter),
                Err(error) => Err(BluetoothError::new(match &error.kind {
                    BluezErrorKind::NotFound => ErrorKind::Unsupported,
                    BluezErrorKind::Internal(InternalErrorKind::DBus(name))
                        if dbus_error_means_no_bluez(name) =>
                    {
                        ErrorKind::Unsupported
                    }
                    _ => ErrorKind::Backend,
                })),
            }
        })
        .await
        .cloned()
    }

    fn ensure_task(slot: &Mutex<Option<JoinHandle<()>>>, task: impl FnOnce() -> JoinHandle<()>) {
        let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let running = match guard.as_ref() {
            Some(handle) => !handle.is_finished(),
            None => false,
        };
        if !running {
            *guard = Some(task());
        }
    }

    #[derive(Default)]
    struct DiscoveredServices {
        services: Vec<Service>,
        characteristics: HashMap<CharacteristicKey, RemoteCharacteristic>,
        descriptors: HashMap<DescriptorKey, RemoteDescriptor>,
    }

    async fn walk_services(
        device: &bluer::Device,
        fallback: ErrorKind,
    ) -> Result<DiscoveredServices, BluetoothError> {
        let mut out = DiscoveredServices::default();
        for remote_service in bluez(device.services().await, fallback)? {
            let service_uuid = to_our_uuid(&bluez(remote_service.uuid().await, fallback)?)?;
            let primary = bluez(remote_service.primary().await, fallback)?;
            let mut included_services = Vec::new();
            for id in bluez(remote_service.includes().await, fallback)? {
                if let Ok(included) = device.service(id).await
                    && let Ok(uuid) = included.uuid().await
                    && let Ok(ours) = to_our_uuid(&uuid)
                {
                    included_services.push(ours);
                }
            }
            let mut characteristics = Vec::new();
            for remote_char in bluez(remote_service.characteristics().await, fallback)? {
                let char_uuid = to_our_uuid(&bluez(remote_char.uuid().await, fallback)?)?;
                let flags = bluez(remote_char.flags().await, fallback)?;
                let properties = bluez_flags_to_properties(&[
                    ("broadcast", flags.broadcast),
                    ("read", flags.read),
                    ("write-without-response", flags.write_without_response),
                    ("write", flags.write),
                    ("notify", flags.notify),
                    ("indicate", flags.indicate),
                    (
                        "authenticated-signed-writes",
                        flags.authenticated_signed_writes,
                    ),
                    ("extended-properties", flags.extended_properties),
                    ("reliable-write", flags.reliable_write),
                    ("writable-auxiliaries", flags.writable_auxiliaries),
                ]);
                let mut descriptors = Vec::new();
                for remote_desc in bluez(remote_char.descriptors().await, fallback)? {
                    let descriptor = Descriptor {
                        uuid: to_our_uuid(&bluez(remote_desc.uuid().await, fallback)?)?,
                        characteristic_uuid: char_uuid.clone(),
                        service_uuid: service_uuid.clone(),
                        value: None,
                    };
                    out.descriptors.insert(
                        (
                            service_uuid.clone(),
                            char_uuid.clone(),
                            descriptor.uuid.clone(),
                        ),
                        remote_desc.clone(),
                    );
                    descriptors.push(descriptor);
                }
                let value = bluez(remote_char.cached_value().await, fallback).ok();
                out.characteristics.insert(
                    (service_uuid.clone(), char_uuid.clone()),
                    remote_char.clone(),
                );
                characteristics.push(Characteristic {
                    uuid: char_uuid,
                    service_uuid: service_uuid.clone(),
                    properties,
                    descriptors,
                    value,
                });
            }
            out.services.push(Service {
                uuid: service_uuid,
                primary,
                characteristics,
                included_services,
            });
        }
        Ok(out)
    }

    async fn scan_snapshot(device: &bluer::Device) -> Result<Option<ScanResult>, BluezError> {
        let Some(rssi) = device.rssi().await? else {
            return Ok(None);
        };
        let name = device.name().await?;
        let tx_power = device.tx_power().await?;
        let uuids = device.uuids().await?.unwrap_or_default();
        let manufacturer: Vec<(u16, Vec<u8>)> = device
            .manufacturer_data()
            .await?
            .unwrap_or_default()
            .into_iter()
            .collect();
        let advertisement = AdvertisementData {
            local_name: name.clone(),
            manufacturer_data: manufacturer_data_to_bytes(&manufacturer),
            service_uuids: uuids
                .iter()
                .filter_map(|uuid| Uuid::parse(&uuid.to_string()).ok())
                .collect(),
            tx_power: tx_power.map(clamp_dbm),
        };
        Ok(Some(ScanResult {
            id: DeviceId::new(device.address().to_string()),
            name,
            rssi: Some(clamp_dbm(rssi)),
            advertisement,
        }))
    }

    fn watch_device(
        adapter: &Adapter,
        address: Address,
        events: &mpsc::UnboundedSender<ConnectionEvent>,
    ) -> Option<JoinHandle<()>> {
        let device = adapter.device(address).ok()?;
        let events = events.clone();
        Some(tokio::spawn(async move {
            let Ok(changes) = device.events().await else {
                return;
            };
            let mut changes = Box::pin(changes);
            while let Some(change) = changes.next().await {
                if let DeviceEvent::PropertyChanged(DeviceProperty::Connected(connected)) = change {
                    let id = DeviceId::new(address.to_string());
                    let event = if connected {
                        ConnectionEvent::Connected(id)
                    } else {
                        ConnectionEvent::Disconnected(id)
                    };
                    let _ = events.send(event);
                }
            }
        }))
    }

    struct ScanRun {
        task: JoinHandle<()>,
    }

    struct Subscription {
        values: broadcast::Sender<ValueNotification>,
        task: JoinHandle<()>,
    }

    #[derive(Default)]
    struct DeviceGatt {
        characteristics: HashMap<CharacteristicKey, RemoteCharacteristic>,
        descriptors: HashMap<DescriptorKey, RemoteDescriptor>,
    }

    pub(super) struct LinuxCentral {
        adapter: OnceCell<Adapter>,
        state_tx: broadcast::Sender<AdapterState>,
        state_task: Mutex<Option<JoinHandle<()>>>,
        events_tx: broadcast::Sender<ConnectionEvent>,
        events_task: Mutex<Option<JoinHandle<()>>>,
        scan: Mutex<Option<ScanRun>>,
        scan_error: Arc<Mutex<Option<BluetoothError>>>,
        subscriptions: Subscriptions,
        gatt: Mutex<HashMap<String, DeviceGatt>>,
    }

    impl LinuxCentral {
        pub(super) fn new() -> Self {
            let (state_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
            let (events_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
            Self {
                adapter: OnceCell::new(),
                state_tx,
                state_task: Mutex::new(None),
                events_tx,
                events_task: Mutex::new(None),
                scan: Mutex::new(None),
                scan_error: Arc::new(Mutex::new(None)),
                subscriptions: Arc::default(),
                gatt: Mutex::new(HashMap::new()),
            }
        }

        fn lock_map<T>(map: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
            map.lock().unwrap_or_else(PoisonError::into_inner)
        }

        async fn adapter(&self) -> Result<Adapter, BluetoothError> {
            default_adapter(&self.adapter).await
        }

        async fn device_for(&self, id: &DeviceId) -> Result<bluer::Device, BluetoothError> {
            let address: Address = id
                .as_str()
                .parse()
                .map_err(|_| BluetoothError::new(ErrorKind::InvalidIdentifiers))?;
            let adapter = self.adapter().await?;
            adapter
                .device(address)
                .map_err(|_| BluetoothError::new(ErrorKind::InvalidIdentifiers))
        }

        fn forget(&self, id: &DeviceId) {
            Self::lock_map(&self.gatt).remove(id.as_str());
            Self::lock_map(&self.subscriptions).retain(|(device, _, _), subscription| {
                let keep = device != id.as_str();
                if !keep {
                    subscription.task.abort();
                }
                keep
            });
        }

        async fn remote_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> Result<RemoteCharacteristic, BluetoothError> {
            if let Some(found) = Self::lock_map(&self.gatt)
                .get(id.as_str())
                .and_then(|gatt| {
                    gatt.characteristics.get(&(
                        characteristic.service_uuid.clone(),
                        characteristic.uuid.clone(),
                    ))
                })
            {
                return Ok(found.clone());
            }
            let device = self.device_for(id).await?;
            let discovered = walk_services(&device, ErrorKind::Backend).await?;
            let found = discovered
                .characteristics
                .get(&(
                    characteristic.service_uuid.clone(),
                    characteristic.uuid.clone(),
                ))
                .cloned()
                .ok_or_else(|| BluetoothError::new(ErrorKind::CharacteristicNotFound))?;
            Self::lock_map(&self.gatt).insert(
                id.as_str().to_owned(),
                DeviceGatt {
                    characteristics: discovered.characteristics,
                    descriptors: discovered.descriptors,
                },
            );
            Ok(found)
        }

        async fn remote_descriptor(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
        ) -> Result<RemoteDescriptor, BluetoothError> {
            if let Some(found) = Self::lock_map(&self.gatt)
                .get(id.as_str())
                .and_then(|gatt| {
                    gatt.descriptors.get(&(
                        descriptor.service_uuid.clone(),
                        descriptor.characteristic_uuid.clone(),
                        descriptor.uuid.clone(),
                    ))
                })
            {
                return Ok(found.clone());
            }
            let device = self.device_for(id).await?;
            let discovered = walk_services(&device, ErrorKind::Backend).await?;
            let found = discovered
                .descriptors
                .get(&(
                    descriptor.service_uuid.clone(),
                    descriptor.characteristic_uuid.clone(),
                    descriptor.uuid.clone(),
                ))
                .cloned()
                .ok_or_else(|| BluetoothError::new(ErrorKind::DescriptorNotFound))?;
            Self::lock_map(&self.gatt).insert(
                id.as_str().to_owned(),
                DeviceGatt {
                    characteristics: discovered.characteristics,
                    descriptors: discovered.descriptors,
                },
            );
            Ok(found)
        }
    }

    impl CentralBackend for LinuxCentral {
        fn adapter_state(&self) -> BackendFuture<'_, Result<AdapterState, BluetoothError>> {
            Box::pin(raced(async move {
                let adapter = self.adapter().await?;
                let powered = bluez(adapter.is_powered().await, ErrorKind::Backend)?;
                Ok(bluez_powered_to_adapter_state(powered))
            }))
        }

        fn state_changes(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<AdapterState>, BluetoothError>> {
            Box::pin(raced(async move {
                let adapter = self.adapter().await?;
                ensure_task(&self.state_task, || {
                    let adapter = adapter.clone();
                    let state_tx = self.state_tx.clone();
                    tokio::spawn(async move {
                        let Ok(events) = adapter.events().await else {
                            return;
                        };
                        let mut events = Box::pin(events);
                        while let Some(event) = events.next().await {
                            if let AdapterEvent::PropertyChanged(AdapterProperty::Powered(
                                powered,
                            )) = event
                            {
                                let _ = state_tx.send(bluez_powered_to_adapter_state(powered));
                            }
                        }
                    })
                });
                Ok(self.state_tx.subscribe())
            }))
        }

        fn start_scan(
            &self,
            filter: ScanFilter,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ScanResult>, BluetoothError>> {
            Box::pin(raced(async move {
                if Self::lock_map(&self.scan)
                    .as_ref()
                    .is_some_and(|run| !run.task.is_finished())
                {
                    return Err(BluetoothError::new(ErrorKind::InProgress));
                }
                let adapter = self.adapter().await?;
                let mut filter_uuids = HashSet::new();
                for uuid in &filter.service_uuids {
                    filter_uuids.insert(to_bluer_uuid(uuid)?);
                }
                let discovery_filter = DiscoveryFilter {
                    uuids: filter_uuids,
                    transport: DiscoveryTransport::Le,
                    duplicate_data: true,
                    ..DiscoveryFilter::default()
                };
                bluez(
                    adapter.set_discovery_filter(discovery_filter).await,
                    ErrorKind::ScanStartFailed,
                )?;
                let discovery = bluez(
                    adapter.discover_devices_with_changes().await,
                    ErrorKind::ScanStartFailed,
                )?;
                Self::lock_map(&self.scan_error).take();
                let failure = Arc::clone(&self.scan_error);
                let (results, receiver) = broadcast::channel(CHANNEL_CAPACITY);
                let scan_adapter = adapter.clone();
                let task = tokio::spawn(async move {
                    let mut discovery = Box::pin(discovery);
                    let mut adapter_events = match scan_adapter.events().await {
                        Ok(events) => events.boxed(),
                        Err(_) => futures::stream::pending().boxed(),
                    };
                    loop {
                        let event = tokio::select! {
                            event = discovery.next() => event,
                            Some(event) = adapter_events.next() => {
                                if matches!(
                                    event,
                                    AdapterEvent::PropertyChanged(AdapterProperty::Powered(false))
                                ) {
                                    *Self::lock_map(&failure) =
                                        Some(BluetoothError::new(ErrorKind::PoweredOff));
                                    break;
                                }
                                continue;
                            }
                        };
                        let Some(event) = event else {
                            *Self::lock_map(&failure) =
                                Some(BluetoothError::new(ErrorKind::ScanStartFailed));
                            break;
                        };
                        if results.receiver_count() == 0 {
                            break;
                        }
                        let AdapterEvent::DeviceAdded(address) = event else {
                            continue;
                        };
                        let Ok(device) = scan_adapter.device(address) else {
                            continue;
                        };
                        let snapshot = match timeout(OP_TIMEOUT, scan_snapshot(&device)).await {
                            Ok(Ok(Some(result))) => result,
                            _ => continue,
                        };
                        if filter.matches(&snapshot) {
                            let _ = results.send(snapshot);
                        }
                    }
                });
                *Self::lock_map(&self.scan) = Some(ScanRun { task });
                Ok(receiver)
            }))
        }

        fn stop_scan(&self) -> BackendFuture<'_, Result<(), BluetoothError>> {
            if let Some(run) = Self::lock_map(&self.scan).take() {
                run.task.abort();
            }
            Box::pin(ready(Ok(())))
        }

        fn take_scan_error(&self) -> Option<BluetoothError> {
            Self::lock_map(&self.scan_error).take()
        }

        fn system_devices(
            &self,
            service_uuids: &[Uuid],
        ) -> BackendFuture<'_, Result<Vec<DeviceInfo>, BluetoothError>> {
            let service_uuids = service_uuids.to_vec();
            Box::pin(raced(async move {
                let adapter = self.adapter().await?;
                let mut wanted = HashSet::new();
                for uuid in &service_uuids {
                    wanted.insert(to_bluer_uuid(uuid)?);
                }
                let mut devices = Vec::new();
                for address in bluez(adapter.device_addresses().await, ErrorKind::Backend)? {
                    let Ok(device) = adapter.device(address) else {
                        continue;
                    };
                    if !device.is_connected().await.unwrap_or(false) {
                        continue;
                    }
                    let name = device.name().await.ok().flatten();
                    if !wanted.is_empty() {
                        let advertised = device.uuids().await.ok().flatten().unwrap_or_default();
                        if !advertised.iter().any(|uuid| wanted.contains(uuid)) {
                            continue;
                        }
                    }
                    devices.push(DeviceInfo {
                        id: DeviceId::new(address.to_string()),
                        name,
                    });
                }
                Ok(devices)
            }))
        }

        fn connect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            Box::pin(raced(async move {
                let device = self.device_for(&id).await?;
                self.forget(&id);
                bluez(device.connect().await, ErrorKind::ConnectFailed)
            }))
        }

        fn disconnect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            Box::pin(raced(async move {
                let device = self.device_for(&id).await?;
                self.forget(&id);
                match bluez(device.disconnect().await, ErrorKind::Backend) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == ErrorKind::DeviceNotFound => Ok(()),
                    Err(error) => match device.is_connected().await {
                        Ok(false) => Ok(()),
                        _ => Err(error),
                    },
                }
            }))
        }

        fn is_connected(&self, id: &DeviceId) -> BackendFuture<'_, Result<bool, BluetoothError>> {
            let id = id.clone();
            Box::pin(raced(async move {
                let device = self.device_for(&id).await?;
                bluez(device.is_connected().await, ErrorKind::Backend)
            }))
        }

        fn read_rssi(&self, id: &DeviceId) -> BackendFuture<'_, Result<i8, BluetoothError>> {
            let id = id.clone();
            Box::pin(raced(async move {
                let device = self.device_for(&id).await?;
                match bluez(device.rssi().await, ErrorKind::Backend)? {
                    Some(rssi) => Ok(clamp_dbm(rssi)),
                    None if bluez(device.is_connected().await, ErrorKind::Backend)? => {
                        Err(BluetoothError::new(ErrorKind::Unsupported))
                    }
                    None => Err(BluetoothError::new(ErrorKind::Disconnected)),
                }
            }))
        }

        fn request_mtu(
            &self,
            id: &DeviceId,
            _mtu: u16,
        ) -> BackendFuture<'_, Result<u16, BluetoothError>> {
            let id = id.clone();
            Box::pin(raced(async move {
                let device = self.device_for(&id).await?;
                let services = device
                    .services()
                    .await
                    .map_err(|_| BluetoothError::new(ErrorKind::MtuChangeFailed))?;
                for service in services {
                    let Ok(characteristics) = service.characteristics().await else {
                        continue;
                    };
                    for characteristic in characteristics {
                        if let Ok(mtu) = characteristic.mtu().await {
                            return Ok(mtu.clamp(0, u16::MAX as usize) as u16);
                        }
                    }
                }
                Err(BluetoothError::new(ErrorKind::MtuChangeFailed))
            }))
        }

        fn discover_services(
            &self,
            id: &DeviceId,
        ) -> BackendFuture<'_, Result<Vec<Service>, BluetoothError>> {
            let id = id.clone();
            Box::pin(raced(async move {
                let device = self.device_for(&id).await?;
                let discovered = walk_services(&device, ErrorKind::ServicesDiscoveryFailed).await?;
                Self::lock_map(&self.gatt).insert(
                    id.as_str().to_owned(),
                    DeviceGatt {
                        characteristics: discovered.characteristics,
                        descriptors: discovered.descriptors,
                    },
                );
                Ok(discovered.services)
            }))
        }

        fn read_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            let (id, characteristic) = (id.clone(), characteristic.clone());
            Box::pin(raced(async move {
                let remote = self.remote_characteristic(&id, &characteristic).await?;
                bluez(remote.read().await, ErrorKind::CharacteristicReadFailed)
            }))
        }

        fn write_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
            data: &[u8],
            write_type: WriteType,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let (id, characteristic, data) = (id.clone(), characteristic.clone(), data.to_vec());
            Box::pin(raced(async move {
                let remote = self.remote_characteristic(&id, &characteristic).await?;
                let op_type = match write_type {
                    WriteType::WithResponse => WriteOp::Request,
                    WriteType::WithoutResponse => WriteOp::Command,
                };
                let request = CharacteristicWriteRequest {
                    op_type,
                    ..CharacteristicWriteRequest::default()
                };
                bluez(
                    remote.write_ext(&data, &request).await,
                    ErrorKind::CharacteristicWriteFailed,
                )
                .map(|_| ())
            }))
        }

        fn subscribe_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ValueNotification>, BluetoothError>>
        {
            let (id, characteristic) = (id.clone(), characteristic.clone());
            Box::pin(raced(async move {
                let key = (
                    id.as_str().to_owned(),
                    characteristic.service_uuid.clone(),
                    characteristic.uuid.clone(),
                );
                if let Some(subscription) = Self::lock_map(&self.subscriptions).get(&key)
                    && !subscription.task.is_finished()
                {
                    return Ok(subscription.values.subscribe());
                }
                let device = self.device_for(&id).await?;
                let remote = self.remote_characteristic(&id, &characteristic).await?;
                let changes = bluez(
                    remote.notify().await,
                    ErrorKind::CharacteristicNotifyChangeFailed,
                )?;
                let (values, receiver) = broadcast::channel(CHANNEL_CAPACITY);
                let notified = characteristic.clone();
                let sender = values.clone();
                let subscriptions = Arc::clone(&self.subscriptions);
                let finished = key.clone();
                let mut live = Self::lock_map(&self.subscriptions);
                let task = tokio::spawn(async move {
                    let mut changes = Box::pin(changes);
                    let mut link = match device.events().await {
                        Ok(events) => events.boxed(),
                        Err(_) => futures::stream::pending().boxed(),
                    };
                    loop {
                        let value = tokio::select! {
                            value = changes.next() => value,
                            Some(event) = link.next() => {
                                if matches!(
                                    event,
                                    DeviceEvent::PropertyChanged(DeviceProperty::Connected(false))
                                ) {
                                    break;
                                }
                                continue;
                            }
                        };
                        let Some(value) = value else {
                            break;
                        };
                        if sender.receiver_count() == 0 {
                            break;
                        }
                        let _ = sender.send(ValueNotification {
                            characteristic: notified.clone(),
                            value,
                        });
                    }
                    let mut live = Self::lock_map(&subscriptions);
                    if live
                        .get(&finished)
                        .is_some_and(|subscription| subscription.values.same_channel(&sender))
                    {
                        live.remove(&finished);
                    }
                });
                live.insert(key, Subscription { values, task });
                drop(live);
                Ok(receiver)
            }))
        }

        fn unsubscribe_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let key = (
                id.as_str().to_owned(),
                characteristic.service_uuid.clone(),
                characteristic.uuid.clone(),
            );
            if let Some(subscription) = Self::lock_map(&self.subscriptions).remove(&key) {
                subscription.task.abort();
            }
            Box::pin(ready(Ok(())))
        }

        fn read_descriptor(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            let (id, descriptor) = (id.clone(), descriptor.clone());
            Box::pin(raced(async move {
                let remote = self.remote_descriptor(&id, &descriptor).await?;
                bluez(remote.read().await, ErrorKind::DescriptorReadFailed)
            }))
        }

        fn write_descriptor(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
            data: &[u8],
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let (id, descriptor, data) = (id.clone(), descriptor.clone(), data.to_vec());
            Box::pin(raced(async move {
                let remote = self.remote_descriptor(&id, &descriptor).await?;
                bluez(remote.write(&data).await, ErrorKind::DescriptorWriteFailed).map(|_| ())
            }))
        }

        fn connection_events(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ConnectionEvent>, BluetoothError>>
        {
            Box::pin(raced(async move {
                let adapter = self.adapter().await?;
                ensure_task(&self.events_task, || {
                    let events_tx = self.events_tx.clone();
                    tokio::spawn(async move {
                        let Ok(events) = adapter.events().await else {
                            return;
                        };
                        let mut adapter_events = Box::pin(events);
                        let (device_tx, mut device_rx) = mpsc::unbounded_channel();
                        let mut watchers: HashMap<Address, JoinHandle<()>> = HashMap::new();
                        for address in adapter.device_addresses().await.unwrap_or_default() {
                            if let Some(handle) = watch_device(&adapter, address, &device_tx) {
                                watchers.insert(address, handle);
                            }
                        }
                        loop {
                            tokio::select! {
                                event = adapter_events.next() => {
                                    match event {
                                        Some(AdapterEvent::DeviceAdded(address)) => {
                                            if let Entry::Vacant(slot) = watchers.entry(address)
                                                && let Some(handle) =
                                                    watch_device(&adapter, address, &device_tx)
                                            {
                                                slot.insert(handle);
                                            }
                                        }
                                        Some(AdapterEvent::DeviceRemoved(address)) => {
                                            if let Some(handle) = watchers.remove(&address) {
                                                handle.abort();
                                            }
                                        }
                                        Some(_) => {}
                                        None => break,
                                    }
                                }
                                event = device_rx.recv() => {
                                    match event {
                                        Some(event) => {
                                            let _ = events_tx.send(event);
                                        }
                                        None => break,
                                    }
                                }
                            }
                        }
                        for handle in watchers.into_values() {
                            handle.abort();
                        }
                    })
                });
                Ok(self.events_tx.subscribe())
            }))
        }
    }

    fn local_characteristic(
        service_uuid: Uuid,
        characteristic: &Characteristic,
        requests: broadcast::Sender<GattRequest>,
        values: ValueMap,
        notifier: Option<NotifierEntry>,
    ) -> Result<LocalCharacteristic, BluetoothError> {
        let properties = characteristic.properties;
        let characteristic_uuid = characteristic.uuid.clone();

        let read = properties
            .contains(CharacteristicProperties::READ)
            .then(|| {
                let (requests, values) = (requests.clone(), Arc::clone(&values));
                let (service_uuid, characteristic_uuid) =
                    (service_uuid.clone(), characteristic_uuid.clone());
                CharacteristicRead {
                    read: true,
                    fun: Box::new(move |request| {
                        let (requests, values) = (requests.clone(), Arc::clone(&values));
                        let (service_uuid, characteristic_uuid) =
                            (service_uuid.clone(), characteristic_uuid.clone());
                        Box::pin(async move {
                            let _ = requests.send(GattRequest {
                                service_uuid: service_uuid.clone(),
                                characteristic_uuid: characteristic_uuid.clone(),
                                kind: GattRequestKind::Read {
                                    offset: request.offset as usize,
                                },
                            });
                            let value = values
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .get(&(service_uuid.clone(), characteristic_uuid.clone()))
                                .cloned()
                                .unwrap_or_default();
                            if request.offset as usize > value.len() {
                                Err(ReqError::InvalidOffset)
                            } else {
                                Ok(value[request.offset as usize..].to_vec())
                            }
                        })
                    }),
                    ..CharacteristicRead::default()
                }
            });

        let write = (properties.contains(CharacteristicProperties::WRITE)
            || properties.contains(CharacteristicProperties::WRITE_NO_RESPONSE)
            || properties.contains(CharacteristicProperties::AUTHENTICATED_SIGNED_WRITES))
        .then(|| {
            let (requests, values) = (requests.clone(), Arc::clone(&values));
            let (service_uuid, characteristic_uuid) =
                (service_uuid.clone(), characteristic_uuid.clone());
            CharacteristicWrite {
                write: properties.contains(CharacteristicProperties::WRITE),
                write_without_response: properties
                    .contains(CharacteristicProperties::WRITE_NO_RESPONSE),
                reliable_write: properties.contains(CharacteristicProperties::RELIABLE_WRITE),
                authenticated_signed_writes: properties
                    .contains(CharacteristicProperties::AUTHENTICATED_SIGNED_WRITES),
                method: CharacteristicWriteMethod::Fun(Box::new(
                    move |data, request: bluer::gatt::local::CharacteristicWriteRequest| {
                        let (requests, values) = (requests.clone(), Arc::clone(&values));
                        let (service_uuid, characteristic_uuid) =
                            (service_uuid.clone(), characteristic_uuid.clone());
                        Box::pin(async move {
                            let _ = requests.send(GattRequest {
                                service_uuid: service_uuid.clone(),
                                characteristic_uuid: characteristic_uuid.clone(),
                                kind: GattRequestKind::Write {
                                    offset: request.offset as usize,
                                    data: data.clone(),
                                    with_response: matches!(
                                        request.op_type,
                                        WriteOp::Request | WriteOp::Reliable
                                    ),
                                },
                            });
                            let mut map = values.lock().unwrap_or_else(PoisonError::into_inner);
                            let value = map
                                .entry((service_uuid.clone(), characteristic_uuid.clone()))
                                .or_default();
                            if !write_at(value, request.offset as usize, &data) {
                                return Err(ReqError::InvalidOffset);
                            }
                            Ok(())
                        })
                    },
                )),
                ..CharacteristicWrite::default()
            }
        });

        let notify = notifier
            .filter(|_| {
                properties.contains(CharacteristicProperties::NOTIFY)
                    || properties.contains(CharacteristicProperties::INDICATE)
            })
            .map(|entry| CharacteristicNotify {
                notify: properties.contains(CharacteristicProperties::NOTIFY),
                indicate: properties.contains(CharacteristicProperties::INDICATE)
                    && !properties.contains(CharacteristicProperties::NOTIFY),
                method: CharacteristicNotifyMethod::Fun(Box::new(move |session| {
                    let entry = Arc::clone(&entry);
                    Box::pin(async move {
                        *entry.lock().await = Some(session);
                        tokio::spawn(async move {
                            loop {
                                sleep(NOTIFY_POLL_INTERVAL).await;
                                let mut slot = entry.lock().await;
                                let stopped = match slot.as_ref() {
                                    Some(notifier) => notifier.is_stopped(),
                                    None => true,
                                };
                                if stopped {
                                    *slot = None;
                                    break;
                                }
                            }
                        });
                    })
                })),
                ..CharacteristicNotify::default()
            });

        let mut descriptors = Vec::new();
        for descriptor in &characteristic.descriptors {
            if is_automatic_descriptor(descriptor.uuid.as_str()) {
                continue;
            }
            let value = descriptor.value.clone().unwrap_or_default();
            descriptors.push(LocalDescriptor {
                uuid: to_bluer_uuid(&descriptor.uuid)?,
                read: Some(DescriptorRead {
                    read: true,
                    fun: Box::new(move |request| {
                        let value = value.clone();
                        Box::pin(async move {
                            value
                                .get(usize::from(request.offset)..)
                                .map(<[u8]>::to_vec)
                                .ok_or(ReqError::InvalidOffset)
                        })
                    }),
                    ..DescriptorRead::default()
                }),
                ..LocalDescriptor::default()
            });
        }

        Ok(LocalCharacteristic {
            uuid: to_bluer_uuid(&characteristic_uuid)?,
            read,
            write,
            notify,
            descriptors,
            ..LocalCharacteristic::default()
        })
    }

    struct ServedService {
        application: ApplicationHandle,
        characteristics: Vec<Uuid>,
    }

    pub(super) struct LinuxServer {
        adapter: OnceCell<Adapter>,
        served: Mutex<HashMap<Uuid, ServedService>>,
        values: ValueMap,
        notifiers: Mutex<HashMap<(Uuid, Uuid), NotifierEntry>>,
        requests: broadcast::Sender<GattRequest>,
        advertising: Mutex<Option<AdvertisementHandle>>,
    }

    impl LinuxServer {
        pub(super) fn new() -> Self {
            let (requests, _) = broadcast::channel(CHANNEL_CAPACITY);
            Self {
                adapter: OnceCell::new(),
                served: Mutex::new(HashMap::new()),
                values: Arc::new(Mutex::new(HashMap::new())),
                notifiers: Mutex::new(HashMap::new()),
                requests,
                advertising: Mutex::new(None),
            }
        }

        fn lock_map<T>(map: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
            map.lock().unwrap_or_else(PoisonError::into_inner)
        }

        async fn adapter(&self) -> Result<Adapter, BluetoothError> {
            default_adapter(&self.adapter).await
        }
    }

    impl ServerBackend for LinuxServer {
        fn add_service(&self, service: Service) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(raced(async move {
                if Self::lock_map(&self.served).contains_key(&service.uuid) {
                    return Err(BluetoothError::new(ErrorKind::ServerFailed));
                }
                if !service.included_services.is_empty() {
                    return Err(BluetoothError::new(ErrorKind::Unsupported));
                }
                let adapter = self.adapter().await?;
                let mut characteristics = Vec::new();
                let mut local_characteristics = Vec::new();
                let mut notifier_entries = Vec::new();
                let mut initial_values = Vec::new();
                for characteristic in &service.characteristics {
                    initial_values.push((
                        (service.uuid.clone(), characteristic.uuid.clone()),
                        characteristic.value.clone().unwrap_or_default(),
                    ));
                    let notifier = if characteristic
                        .properties
                        .contains(CharacteristicProperties::NOTIFY)
                        || characteristic
                            .properties
                            .contains(CharacteristicProperties::INDICATE)
                    {
                        let entry: NotifierEntry = Arc::new(AsyncMutex::new(None));
                        notifier_entries.push((
                            (service.uuid.clone(), characteristic.uuid.clone()),
                            Arc::clone(&entry),
                        ));
                        Some(entry)
                    } else {
                        None
                    };
                    local_characteristics.push(local_characteristic(
                        service.uuid.clone(),
                        characteristic,
                        self.requests.clone(),
                        Arc::clone(&self.values),
                        notifier,
                    )?);
                    characteristics.push(characteristic.uuid.clone());
                }
                let local_service = LocalService {
                    uuid: to_bluer_uuid(&service.uuid)?,
                    primary: service.primary,
                    characteristics: local_characteristics,
                    ..LocalService::default()
                };
                let application = Application {
                    services: vec![local_service],
                    ..Application::default()
                };
                let handle = bluez(
                    adapter.serve_gatt_application(application).await,
                    ErrorKind::ServerFailed,
                )?;
                Self::lock_map(&self.served).insert(
                    service.uuid.clone(),
                    ServedService {
                        application: handle,
                        characteristics,
                    },
                );
                let mut values = Self::lock_map(&self.values);
                for (key, value) in initial_values {
                    values.insert(key, value);
                }
                drop(values);
                let mut notifiers = Self::lock_map(&self.notifiers);
                for (key, entry) in notifier_entries {
                    notifiers.insert(key, entry);
                }
                Ok(())
            }))
        }

        fn remove_service(&self, uuid: Uuid) -> BackendFuture<'_, Result<(), BluetoothError>> {
            if let Some(served) = Self::lock_map(&self.served).remove(&uuid) {
                {
                    let mut values = Self::lock_map(&self.values);
                    for characteristic in &served.characteristics {
                        values.remove(&(uuid.clone(), characteristic.clone()));
                    }
                }
                let mut notifiers = Self::lock_map(&self.notifiers);
                for characteristic in &served.characteristics {
                    notifiers.remove(&(uuid.clone(), characteristic.clone()));
                }
                drop(notifiers);
                drop(served.application);
            }
            Box::pin(ready(Ok(())))
        }

        fn start_advertising(
            &self,
            options: AdvertiseOptions,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(raced(async move {
                if Self::lock_map(&self.advertising).is_some() {
                    return Err(BluetoothError::new(ErrorKind::InProgress));
                }
                let adapter = self.adapter().await?;
                let mut service_uuids = BTreeSet::new();
                for uuid in &options.service_uuids {
                    service_uuids.insert(to_bluer_uuid(uuid)?);
                }
                let advertisement = Advertisement {
                    advertisement_type: AdvertisementType::Peripheral,
                    service_uuids,
                    local_name: options.local_name.clone(),
                    ..Advertisement::default()
                };
                let handle = bluez(
                    adapter.advertise(advertisement).await,
                    ErrorKind::AdvertiseFailed,
                )?;
                *Self::lock_map(&self.advertising) = Some(handle);
                Ok(())
            }))
        }

        fn stop_advertising(&self) -> BackendFuture<'_, Result<(), BluetoothError>> {
            drop(Self::lock_map(&self.advertising).take());
            Box::pin(ready(Ok(())))
        }

        fn is_advertising(&self) -> BackendFuture<'_, Result<bool, BluetoothError>> {
            Box::pin(raced(async move {
                if Self::lock_map(&self.advertising).is_none() {
                    return Ok(false);
                }
                let adapter = self.adapter().await?;
                if !adapter.is_powered().await.unwrap_or(false) {
                    drop(Self::lock_map(&self.advertising).take());
                }
                Ok(Self::lock_map(&self.advertising).is_some())
            }))
        }

        fn set_characteristic_value(
            &self,
            service: Uuid,
            characteristic: Uuid,
            value: Vec<u8>,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(raced(async move {
                let served = Self::lock_map(&self.served);
                match served.get(&service) {
                    None => return Err(BluetoothError::new(ErrorKind::ServiceNotFound)),
                    Some(served) => {
                        if !served.characteristics.contains(&characteristic) {
                            return Err(BluetoothError::new(ErrorKind::CharacteristicNotFound));
                        }
                    }
                }
                drop(served);
                Self::lock_map(&self.values).insert((service, characteristic), value);
                Ok(())
            }))
        }

        fn notify(
            &self,
            service: Uuid,
            characteristic: Uuid,
            data: &[u8],
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let data = data.to_vec();
            Box::pin(raced(async move {
                {
                    let served = Self::lock_map(&self.served);
                    match served.get(&service) {
                        None => return Err(BluetoothError::new(ErrorKind::ServiceNotFound)),
                        Some(served) => {
                            if !served.characteristics.contains(&characteristic) {
                                return Err(BluetoothError::new(ErrorKind::CharacteristicNotFound));
                            }
                        }
                    }
                }
                let entry = Self::lock_map(&self.notifiers)
                    .get(&(service.clone(), characteristic.clone()))
                    .map(Arc::clone);
                let Some(entry) = entry else {
                    return Err(BluetoothError::new(
                        ErrorKind::CharacteristicNotifyChangeFailed,
                    ));
                };
                let mut slot = entry.lock().await;
                let Some(notifier) = slot.as_mut() else {
                    return Err(BluetoothError::new(
                        ErrorKind::CharacteristicNotifyChangeFailed,
                    ));
                };
                bluez(
                    notifier.notify(data).await,
                    ErrorKind::CharacteristicNotifyChangeFailed,
                )
                .map(|_| ())
            }))
        }

        fn requests(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<GattRequest>, BluetoothError>> {
            Box::pin(ready(Ok(self.requests.subscribe())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_bluez_service_is_told_apart_from_a_failing_one() {
        for missing in [
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "org.freedesktop.DBus.Error.Spawn.ChildExited",
            "org.freedesktop.systemd1.NoSuchUnit",
            "org.freedesktop.systemd1.UnitMasked",
        ] {
            assert!(dbus_error_means_no_bluez(missing), "{missing}");
        }
        for failing in [
            "org.freedesktop.DBus.Error.NoReply",
            "org.freedesktop.DBus.Error.AccessDenied",
            "org.bluez.Error.Failed",
            "",
        ] {
            assert!(!dbus_error_means_no_bluez(failing), "{failing}");
        }
    }

    #[test]
    fn powered_maps_to_adapter_state() {
        assert_eq!(bluez_powered_to_adapter_state(true), AdapterState::On);
        assert_eq!(
            bluez_powered_to_adapter_state(false),
            AdapterState::PoweredOff
        );
    }

    #[test]
    fn bluez_error_names_map_to_specific_kinds() {
        assert_eq!(
            bluez_error_to_kind("AlreadyConnected"),
            Some(ErrorKind::AlreadyConnected)
        );
        assert_eq!(
            bluez_error_to_kind("ConnectionAttemptFailed"),
            Some(ErrorKind::ConnectFailed)
        );
        assert_eq!(bluez_error_to_kind("NotReady"), Some(ErrorKind::PoweredOff));
        assert_eq!(
            bluez_error_to_kind("DoesNotExist"),
            Some(ErrorKind::DeviceNotFound)
        );
        assert_eq!(
            bluez_error_to_kind("NotFound"),
            Some(ErrorKind::DeviceNotFound)
        );
        assert_eq!(
            bluez_error_to_kind("InProgress"),
            Some(ErrorKind::InProgress)
        );
        assert_eq!(
            bluez_error_to_kind("AlreadyExists"),
            Some(ErrorKind::ServerFailed)
        );
        assert_eq!(
            bluez_error_to_kind("org.bluez.Error.NotAuthorized"),
            Some(ErrorKind::Unauthorized)
        );
        assert_eq!(
            bluez_error_to_kind("org.bluez.Error.AuthenticationTimeout"),
            Some(ErrorKind::Unauthorized)
        );
        assert_eq!(
            bluez_error_to_kind("NotAvailable"),
            Some(ErrorKind::Unsupported)
        );
        assert_eq!(
            bluez_error_to_kind("InvalidArguments"),
            Some(ErrorKind::InvalidIdentifiers)
        );
        assert_eq!(
            bluez_error_to_kind("ServicesUnresolved"),
            Some(ErrorKind::ServicesDiscoveryFailed)
        );
        assert_eq!(
            bluez_error_to_kind("NotificationSessionStopped"),
            Some(ErrorKind::CharacteristicNotifyChangeFailed)
        );
        assert_eq!(
            bluez_error_to_kind("IndicationUnconfirmed"),
            Some(ErrorKind::Timeout)
        );
    }

    #[test]
    fn unknown_bluez_errors_have_no_specific_kind() {
        assert_eq!(bluez_error_to_kind("Failed"), None);
        assert_eq!(bluez_error_to_kind("NotPermitted"), None);
        assert_eq!(bluez_error_to_kind(""), None);
        assert_eq!(
            bluez_error_to_kind("org.freedesktop.DBus.Error.ServiceUnknown"),
            None
        );
    }

    #[test]
    fn bluez_flag_names_map_to_property_bits() {
        let properties = bluez_flags_to_properties(&[
            ("read", true),
            ("notify", true),
            ("write", false),
            ("nonsense", true),
        ]);
        assert!(properties.contains(CharacteristicProperties::READ));
        assert!(properties.contains(CharacteristicProperties::NOTIFY));
        assert!(!properties.contains(CharacteristicProperties::WRITE));
        assert_eq!(properties.bits(), 0x12);
        assert!(bluez_flags_to_properties(&[]).is_empty());
        let writer = bluez_flags_to_properties(&[
            ("write", true),
            ("write-without-response", true),
            ("reliable-write", true),
            ("indicate", true),
            ("authenticated-signed-writes", true),
            ("extended-properties", true),
            ("writable-auxiliaries", true),
            ("broadcast", true),
        ]);
        assert_eq!(
            writer.bits(),
            0x08 | 0x04 | 0x100 | 0x20 | 0x40 | 0x80 | 0x200 | 0x01
        );
    }

    #[test]
    fn manufacturer_data_flattens_sorted_entries() {
        assert_eq!(manufacturer_data_to_bytes(&[]), None);
        assert_eq!(
            manufacturer_data_to_bytes(&[(0x004C, vec![1, 2])]),
            Some(vec![0x4C, 0x00, 1, 2])
        );
        let flat = manufacturer_data_to_bytes(&[(2, vec![9]), (1, vec![7, 8])]).unwrap();
        assert_eq!(flat, vec![1, 0, 7, 8, 2, 0, 9]);
    }

    #[test]
    fn dbm_values_clamp_into_i8() {
        assert_eq!(clamp_dbm(-42), -42);
        assert_eq!(clamp_dbm(-200), -128);
        assert_eq!(clamp_dbm(300), 127);
    }
}
