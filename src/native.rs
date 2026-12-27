use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    pin::pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use nsh_core::prelude::*;
#[cfg(not(target_os = "android"))]
use nsh_permissions::Permission;
use nsh_permissions::{Permissions, PermissionsError, Status, status_wire_name};
use tokio::sync::{Notify, broadcast, oneshot};

#[cfg(target_os = "android")]
use crate::android_permissions::{self, system as android};
use crate::{
    AdapterState, AdvertiseOptions, AdvertisementData, BluetoothError, Central, Characteristic,
    CharacteristicProperties, ConnectOptions, ConnectionEvent, Descriptor, DeviceFilter, DeviceId,
    DeviceInfo, ErrorKind, GattRequest, GattRequestKind, RequestDeviceOptions, ScanFilter,
    ScanResult, Server, Service, Uuid, ValueNotification, WriteType,
};

#[derive(JsObject, Clone, Debug, Default)]
pub struct NativeConnectOptions {
    pub timeout_ms: Option<u64>,
    pub max_attempts: Option<u32>,
}

#[derive(JsObject, Clone, Debug, Default)]
pub struct NativeScanFilter {
    pub service_uuids: Vec<String>,
    pub device_ids: Vec<String>,
}

#[derive(JsObject, Clone, Debug, Default)]
pub struct NativeDeviceFilter {
    pub service_uuids: Vec<String>,
    pub name: Option<String>,
    pub name_prefix: Option<String>,
}

#[derive(JsObject, Clone, Debug, Default)]
pub struct NativeRequestDeviceOptions {
    pub filters: Vec<NativeDeviceFilter>,
    pub optional_services: Vec<String>,
}

#[derive(JsObject, Clone, Debug, Default)]
pub struct NativeAdvertiseOptions {
    pub local_name: Option<String>,
    pub service_uuids: Vec<String>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeAdvertisementData {
    pub local_name: Option<String>,
    pub manufacturer_data: Option<Vec<u8>>,
    pub service_uuids: Vec<String>,
    pub tx_power: Option<i32>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeScanResult {
    pub id: String,
    pub name: Option<String>,
    pub rssi: Option<i32>,
    pub advertisement: NativeAdvertisementData,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeDescriptor {
    pub uuid: String,
    pub characteristic_uuid: String,
    pub service_uuid: String,
    pub value: Option<Vec<u8>>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeCharacteristic {
    pub uuid: String,
    pub service_uuid: String,
    pub properties: u16,
    pub descriptors: Vec<NativeDescriptor>,
    pub value: Option<Vec<u8>>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeService {
    pub uuid: String,
    pub primary: bool,
    pub characteristics: Vec<NativeCharacteristic>,
    pub included_services: Vec<String>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeDeviceInfo {
    pub id: String,
    pub name: Option<String>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeNotification {
    pub device_id: String,
    pub characteristic: NativeCharacteristic,
    pub value: Vec<u8>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeGattRequest {
    pub service_uuid: String,
    pub characteristic_uuid: String,
    pub kind: String,
    pub offset: usize,
    pub data: Option<Vec<u8>>,
    pub with_response: Option<bool>,
}

#[derive(JsObject, Clone, Debug)]
pub struct NativeBluetoothEvent {
    pub kind: String,
    #[prop(skip_none)]
    pub scan_id: Option<u64>,
    #[prop(skip_none)]
    pub adapter_state: Option<String>,
    #[prop(skip_none)]
    pub scan_result: Option<NativeScanResult>,
    #[prop(skip_none)]
    pub device_id: Option<String>,
    #[prop(skip_none)]
    pub connected: Option<bool>,
    #[prop(skip_none)]
    pub notification: Option<NativeNotification>,
    #[prop(skip_none)]
    pub request: Option<NativeGattRequest>,
    #[prop(skip_none)]
    pub error_code: Option<String>,
}

type CentralFactory = Arc<dyn Fn() -> Central + Send + Sync>;
type ServerFactory = Arc<dyn Fn() -> Result<Server, BluetoothError> + Send + Sync>;

struct Events {
    queue: Mutex<VecDeque<NativeBluetoothEvent>>,
    changed: Notify,
    epoch: AtomicU64,
    closed: AtomicBool,
}

impl Default for Events {
    fn default() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            changed: Notify::new(),
            epoch: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        }
    }
}

impl Events {
    fn queue(&self) -> MutexGuard<'_, VecDeque<NativeBluetoothEvent>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, event: NativeBluetoothEvent) {
        self.closed.store(false, Ordering::SeqCst);
        self.queue().push_back(event);
        self.changed.notify_waiters();
    }

    fn stop(&self) {
        self.queue().clear();
        self.closed.store(true, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
    }

    async fn next(&self) -> Option<NativeBluetoothEvent> {
        let started = self.epoch.load(Ordering::SeqCst);
        loop {
            let mut waiting = pin!(self.changed.notified());
            waiting.as_mut().enable();
            if self.epoch.load(Ordering::SeqCst) != started {
                return None;
            }
            let queued = self.queue().pop_front();
            if let Some(event) = queued {
                return Some(event);
            }
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            waiting.await;
        }
    }
}

struct ScanPump {
    stop: oneshot::Sender<()>,
    handle: Task,
}

struct Inner {
    #[cfg_attr(target_os = "android", allow(dead_code))]
    permissions: Permissions,
    central_factory: CentralFactory,
    server_factory: ServerFactory,
    central: Mutex<Option<Central>>,
    server: Mutex<Option<Arc<Server>>>,
    events: Arc<Events>,
    permission_ready: AtomicBool,
    permission_gate: tokio::sync::Mutex<()>,
    central_gate: tokio::sync::Mutex<()>,
    server_gate: tokio::sync::Mutex<()>,
    events_gate: tokio::sync::Mutex<()>,
    events_started: AtomicBool,
    pumps: Mutex<Vec<Task>>,
    scan: Mutex<Option<ScanPump>>,
    subscriptions: Mutex<HashMap<String, Task>>,
    server_pump: Mutex<Option<Task>>,
    cancels: Mutex<HashMap<String, u64>>,
}

impl Inner {
    fn new(
        permissions: Permissions,
        central_factory: CentralFactory,
        server_factory: ServerFactory,
    ) -> Self {
        Self {
            permissions,
            central_factory,
            server_factory,
            central: Mutex::new(None),
            server: Mutex::new(None),
            events: Arc::new(Events::default()),
            permission_ready: AtomicBool::new(false),
            permission_gate: tokio::sync::Mutex::new(()),
            central_gate: tokio::sync::Mutex::new(()),
            server_gate: tokio::sync::Mutex::new(()),
            events_gate: tokio::sync::Mutex::new(()),
            events_started: AtomicBool::new(false),
            pumps: Mutex::new(Vec::new()),
            scan: Mutex::new(None),
            subscriptions: Mutex::new(HashMap::new()),
            server_pump: Mutex::new(None),
            cancels: Mutex::new(HashMap::new()),
        }
    }

    fn cached_central(&self) -> Option<Central> {
        self.central
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn cached_server(&self) -> Option<Arc<Server>> {
        self.server
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn android_host_available(&self) -> Result<(), JsError> {
        #[cfg(target_os = "android")]
        {
            let probe = Central::platform_central();
            if !probe.is_supported().await {
                return Err(into_js(BluetoothError::new(ErrorKind::Unsupported)));
            }
        }
        Ok(())
    }

    async fn ensure_permission(&self) -> Result<(), JsError> {
        if !cfg!(any(target_vendor = "apple", target_os = "android")) {
            return Ok(());
        }
        if self.permission_ready.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _gate = self.permission_gate.lock().await;
        if self.permission_ready.load(Ordering::SeqCst) {
            return Ok(());
        }
        #[cfg(target_os = "android")]
        let status = {
            let sdk = android::sdk();
            android::request(android_permissions::bluetooth_permissions(sdk))
                .await
                .map_err(into_js)?
        };
        #[cfg(not(target_os = "android"))]
        let status = self
            .permissions
            .request(Permission::Bluetooth)
            .await
            .map_err(permission_error)?;
        require_granted(status).map_err(into_js)?;
        self.permission_ready.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn ensure_scan_permission(&self) -> Result<(), JsError> {
        #[cfg(target_os = "android")]
        {
            let needed = android_permissions::scan_permissions(android::sdk());
            let status = android::request(needed).await.map_err(into_js)?;
            require_granted(status).map_err(into_js)?;
        }
        Ok(())
    }

    async fn permission(&self, ask: bool) -> Result<Status, JsError> {
        if !cfg!(any(target_vendor = "apple", target_os = "android")) {
            return Ok(Status::Granted);
        }
        #[cfg(target_os = "android")]
        {
            let sdk = android::sdk();
            let mut needed = android_permissions::bluetooth_permissions(sdk).to_vec();
            needed.extend_from_slice(android_permissions::scan_permissions(sdk));
            let status = if ask {
                android::request(&needed).await
            } else {
                android::status(&needed)
            };
            status.map_err(into_js)
        }
        #[cfg(not(target_os = "android"))]
        {
            let status = if ask {
                self.permissions.request(Permission::Bluetooth).await
            } else {
                self.permissions.check(Permission::Bluetooth).await
            };
            status.map_err(permission_error)
        }
    }

    fn cancel_generation(&self, id: &str) -> u64 {
        self.cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .copied()
            .unwrap_or(0)
    }

    async fn connect(&self, id: &str, options: NativeConnectOptions) -> Result<(), JsError> {
        let generation = self.cancel_generation(id);
        let central = self.central().await?;
        if self.cancel_generation(id) != generation {
            return Err(into_js(BluetoothError::new(ErrorKind::Cancelled)));
        }
        let max_attempts = u8::try_from(options.max_attempts.unwrap_or(1))
            .unwrap_or(u8::MAX)
            .max(1);
        central
            .device(&DeviceId::new(id))
            .connect(ConnectOptions {
                timeout: options.timeout_ms.map(Duration::from_millis),
                max_attempts,
            })
            .await
            .map_err(into_js)
    }

    fn cancel_connect(&self, id: &str) -> Result<(), JsError> {
        *self
            .cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.to_owned())
            .or_default() += 1;
        if let Some(central) = self.cached_central() {
            central
                .device(&DeviceId::new(id))
                .cancel_connect()
                .map_err(into_js)?;
        }
        Ok(())
    }

    async fn central(&self) -> Result<Central, JsError> {
        self.android_host_available().await?;
        self.ensure_permission().await?;
        if let Some(central) = self.cached_central() {
            return Ok(central);
        }
        let _gate = self.central_gate.lock().await;
        if let Some(central) = self.cached_central() {
            return Ok(central);
        }
        let central = (self.central_factory)();
        *self.central.lock().unwrap_or_else(PoisonError::into_inner) = Some(central.clone());
        Ok(central)
    }

    async fn server(&self) -> Result<Arc<Server>, JsError> {
        self.android_host_available().await?;
        self.ensure_permission().await?;
        if let Some(server) = self.cached_server() {
            return Ok(server);
        }
        let _gate = self.server_gate.lock().await;
        if let Some(server) = self.cached_server() {
            return Ok(server);
        }
        let server = Arc::new((self.server_factory)().map_err(into_js)?);
        *self.server.lock().unwrap_or_else(PoisonError::into_inner) = Some(server.clone());
        Ok(server)
    }

    async fn start_events(&self) -> Result<(), JsError> {
        if self.events_started.load(Ordering::SeqCst) {
            return Ok(());
        }
        let _gate = self.events_gate.lock().await;
        if self.events_started.load(Ordering::SeqCst) {
            return Ok(());
        }
        let central = self.central().await?;
        let state_changes = central.state_changes().await.map_err(into_js)?;
        let connections = central.connection_events().await.map_err(into_js)?;
        let adapter_pump =
            spawn_task(adapter_pump(state_changes, self.events.clone())).map_err(into_js)?;
        let connection_pump = match spawn_task(connection_pump(connections, self.events.clone())) {
            Ok(handle) => handle,
            Err(error) => {
                adapter_pump.abort();
                return Err(into_js(error));
            }
        };
        self.pumps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend([adapter_pump, connection_pump]);
        self.events_started.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn start_scan(&self, scan_id: u64, filter: ScanFilter) -> Result<(), JsError> {
        {
            let mut slot = self.scan.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.as_ref().is_some_and(|pump| !pump.handle.is_finished()) {
                return Err(into_js(BluetoothError::new(ErrorKind::InProgress)));
            }
            *slot = None;
        }
        let central = self.central().await?;
        self.ensure_scan_permission().await?;
        let mut stream = central.scan(filter).await.map_err(into_js)?;
        let (stop, mut stopped) = oneshot::channel();
        let events = self.events.clone();
        let handle = spawn_task(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stopped => {
                        stream.stop().await;
                        events.push(NativeBluetoothEvent::scan_ended(scan_id));
                        return;
                    }
                    result = stream.recv() => match result {
                        Some(result) => {
                            events.push(NativeBluetoothEvent::scan_result(scan_id, result));
                        }
                        None => {
                            events.push(match stream.error() {
                                Some(error) => NativeBluetoothEvent::scan_failed(scan_id, error),
                                None => NativeBluetoothEvent::scan_ended(scan_id),
                            });
                            return;
                        }
                    },
                }
            }
        })
        .map_err(into_js)?;
        *self.scan.lock().unwrap_or_else(PoisonError::into_inner) = Some(ScanPump { stop, handle });
        Ok(())
    }

    async fn stop_scan(&self) -> Result<(), JsError> {
        let pump = self
            .scan
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(pump) = pump {
            let _ = pump.stop.send(());
            let _ = pump.handle.await;
        }
        Ok(())
    }

    async fn subscribe(
        &self,
        id: &str,
        characteristic: NativeCharacteristic,
    ) -> Result<(), JsError> {
        let central = self.central().await?;
        let characteristic = to_characteristic(characteristic)?;
        let device = central.device(&DeviceId::new(id));
        let mut receiver = device
            .subscribe_characteristic(&characteristic)
            .await
            .map_err(into_js)?;
        let key = subscription_key(id, &characteristic);
        let events = self.events.clone();
        let device_id = id.to_owned();
        let handle = spawn_task(async move {
            loop {
                match receiver.recv().await {
                    Ok(notification) => {
                        events.push(NativeBluetoothEvent::notification(&device_id, notification));
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        })
        .map_err(into_js)?;
        if let Some(old) = self
            .subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, handle)
        {
            old.abort();
        }
        Ok(())
    }

    async fn unsubscribe(
        &self,
        id: &str,
        characteristic: NativeCharacteristic,
    ) -> Result<(), JsError> {
        let central = self.central().await?;
        let characteristic = to_characteristic(characteristic)?;
        let device = central.device(&DeviceId::new(id));
        device
            .unsubscribe_characteristic(&characteristic)
            .await
            .map_err(into_js)?;
        let key = subscription_key(id, &characteristic);
        if let Some(handle) = self
            .subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key)
        {
            handle.abort();
        }
        Ok(())
    }

    async fn start_server_events(&self) -> Result<(), JsError> {
        {
            let slot = self
                .server_pump
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if slot.as_ref().is_some_and(|handle| !handle.is_finished()) {
                return Ok(());
            }
        }
        let server = self.server().await?;
        let mut receiver = server.requests().await.map_err(into_js)?;
        let events = self.events.clone();
        let handle = spawn_task(async move {
            loop {
                match receiver.recv().await {
                    Ok(request) => events.push(NativeBluetoothEvent::gatt_request(request)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        })
        .map_err(into_js)?;
        let mut slot = self
            .server_pump
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = slot.replace(handle) {
            old.abort();
        }
        Ok(())
    }

    async fn stop_events(&self) {
        self.events_started.store(false, Ordering::SeqCst);
        for handle in self
            .pumps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            handle.abort();
        }
        let pump = self
            .scan
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(pump) = pump {
            let _ = pump.stop.send(());
            let _ = pump.handle.await;
        }
        for (_, handle) in self
            .subscriptions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .server_pump
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
        self.events.stop();
    }
}

#[class]
pub struct NativeBluetooth {
    inner: Arc<Inner>,
}

#[class]
impl NativeBluetooth {
    pub fn new() -> NativeBluetooth {
        NativeBluetooth::with_parts(
            Permissions::new(),
            Arc::new(Central::platform_central),
            Arc::new(Server::platform_server),
        )
    }

    pub async fn is_supported(this: Instance<Self>) -> Result<bool, JsError> {
        let inner = this.with(|native| native.inner.clone());
        Ok(inner.central().await?.is_supported().await)
    }

    pub async fn adapter_state(this: Instance<Self>) -> Result<String, JsError> {
        let inner = this.with(|native| native.inner.clone());
        let state = inner.central().await?.state().await.map_err(into_js)?;
        Ok(adapter_state_name(state).to_owned())
    }

    pub async fn system_devices(
        this: Instance<Self>,
        service_uuids: Vec<String>,
    ) -> Result<Vec<NativeDeviceInfo>, JsError> {
        let inner = this.with(|native| native.inner.clone());
        let uuids = service_uuids
            .iter()
            .map(|uuid| parse_uuid(uuid))
            .collect::<Result<Vec<_>, _>>()?;
        let devices = inner
            .central()
            .await?
            .system_devices(&uuids)
            .await
            .map_err(into_js)?;
        Ok(devices.into_iter().map(native_device_info).collect())
    }

    pub async fn start_scan(
        this: Instance<Self>,
        scan_id: u64,
        filter: Option<NativeScanFilter>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner
            .start_scan(scan_id, to_scan_filter(filter.unwrap_or_default())?)
            .await
    }

    pub async fn stop_scan(this: Instance<Self>) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.stop_scan().await
    }

    pub async fn request_device(
        this: Instance<Self>,
        options: Option<NativeRequestDeviceOptions>,
    ) -> Result<NativeDeviceInfo, JsError> {
        let inner = this.with(|native| native.inner.clone());
        let options = to_request_options(options.unwrap_or_default())?;
        inner
            .central()
            .await?
            .request_device(options)
            .await
            .map(native_device_info)
            .map_err(into_js)
    }

    pub async fn connect(
        this: Instance<Self>,
        id: String,
        options: Option<NativeConnectOptions>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.connect(&id, options.unwrap_or_default()).await
    }

    pub async fn cancel_connect(this: Instance<Self>, id: String) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.cancel_connect(&id)
    }

    pub async fn disconnect(this: Instance<Self>, id: String) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .disconnect()
            .await
            .map_err(into_js)
    }

    pub async fn is_connected(this: Instance<Self>, id: String) -> Result<bool, JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .is_connected()
            .await
            .map_err(into_js)
    }

    pub async fn read_rssi(this: Instance<Self>, id: String) -> Result<i32, JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .read_rssi()
            .await
            .map(i32::from)
            .map_err(into_js)
    }

    pub async fn request_mtu(this: Instance<Self>, id: String, mtu: u16) -> Result<u16, JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .request_mtu(mtu)
            .await
            .map_err(into_js)
    }

    pub async fn discover_services(
        this: Instance<Self>,
        id: String,
    ) -> Result<Vec<NativeService>, JsError> {
        let inner = this.with(|native| native.inner.clone());
        let services = inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .discover_services()
            .await
            .map_err(into_js)?;
        Ok(services.into_iter().map(native_service).collect())
    }

    pub async fn read_characteristic(
        this: Instance<Self>,
        id: String,
        characteristic: NativeCharacteristic,
    ) -> Result<Vec<u8>, JsError> {
        let inner = this.with(|native| native.inner.clone());
        let characteristic = to_characteristic(characteristic)?;
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .read_characteristic(&characteristic)
            .await
            .map_err(into_js)
    }

    pub async fn write_characteristic(
        this: Instance<Self>,
        id: String,
        characteristic: NativeCharacteristic,
        data: Vec<u8>,
        with_response: Option<bool>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let characteristic = to_characteristic(characteristic)?;
        let write_type = if with_response.unwrap_or(true) {
            WriteType::WithResponse
        } else {
            WriteType::WithoutResponse
        };
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .write_characteristic(&characteristic, &data, write_type)
            .await
            .map_err(into_js)
    }

    pub async fn subscribe_characteristic(
        this: Instance<Self>,
        id: String,
        characteristic: NativeCharacteristic,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.subscribe(&id, characteristic).await
    }

    pub async fn unsubscribe_characteristic(
        this: Instance<Self>,
        id: String,
        characteristic: NativeCharacteristic,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.unsubscribe(&id, characteristic).await
    }

    pub async fn read_descriptor(
        this: Instance<Self>,
        id: String,
        descriptor: NativeDescriptor,
    ) -> Result<Vec<u8>, JsError> {
        let inner = this.with(|native| native.inner.clone());
        let descriptor = to_descriptor(descriptor)?;
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .read_descriptor(&descriptor)
            .await
            .map_err(into_js)
    }

    pub async fn write_descriptor(
        this: Instance<Self>,
        id: String,
        descriptor: NativeDescriptor,
        data: Vec<u8>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let descriptor = to_descriptor(descriptor)?;
        inner
            .central()
            .await?
            .device(&DeviceId::new(id))
            .write_descriptor(&descriptor, &data)
            .await
            .map_err(into_js)
    }

    pub async fn add_service(this: Instance<Self>, service: NativeService) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let service = to_service(service)?;
        inner
            .server()
            .await?
            .add_service(service)
            .await
            .map_err(into_js)
    }

    pub async fn remove_service(this: Instance<Self>, uuid: String) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let uuid = parse_uuid(&uuid)?;
        inner
            .server()
            .await?
            .remove_service(uuid)
            .await
            .map_err(into_js)
    }

    pub async fn start_advertising(
        this: Instance<Self>,
        options: Option<NativeAdvertiseOptions>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let options = to_advertise_options(options.unwrap_or_default())?;
        inner
            .server()
            .await?
            .advertise(options)
            .await
            .map_err(into_js)
    }

    pub async fn stop_advertising(this: Instance<Self>) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner
            .server()
            .await?
            .stop_advertising()
            .await
            .map_err(into_js)
    }

    pub async fn is_advertising(this: Instance<Self>) -> Result<bool, JsError> {
        let inner = this.with(|native| native.inner.clone());
        Ok(inner.server().await?.is_advertising().await)
    }

    pub async fn set_characteristic_value(
        this: Instance<Self>,
        service_uuid: String,
        characteristic_uuid: String,
        value: Vec<u8>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let service = parse_uuid(&service_uuid)?;
        let characteristic = parse_uuid(&characteristic_uuid)?;
        inner
            .server()
            .await?
            .set_characteristic_value(service, characteristic, value)
            .await
            .map_err(into_js)
    }

    pub async fn notify(
        this: Instance<Self>,
        service_uuid: String,
        characteristic_uuid: String,
        value: Vec<u8>,
    ) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        let service = parse_uuid(&service_uuid)?;
        let characteristic = parse_uuid(&characteristic_uuid)?;
        inner
            .server()
            .await?
            .notify(service, characteristic, &value)
            .await
            .map_err(into_js)
    }

    pub async fn start_server_events(this: Instance<Self>) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.start_server_events().await
    }

    pub async fn start_events(this: Instance<Self>) -> Result<(), JsError> {
        let inner = this.with(|native| native.inner.clone());
        inner.start_events().await
    }

    pub async fn next_event(this: Instance<Self>) -> Result<Option<NativeBluetoothEvent>, JsError> {
        let events = this.with(|native| native.inner.events.clone());
        Ok(events.next().await)
    }

    pub async fn stop_events(this: Instance<Self>) {
        let inner = this.with(|native| native.inner.clone());
        inner.stop_events().await;
    }

    pub async fn check_permission(this: Instance<Self>) -> Result<String, JsError> {
        let inner = this.with(|native| native.inner.clone());
        Ok(status_wire_name(inner.permission(false).await?).to_owned())
    }

    pub async fn request_permission(this: Instance<Self>) -> Result<String, JsError> {
        let inner = this.with(|native| native.inner.clone());
        Ok(status_wire_name(inner.permission(true).await?).to_owned())
    }
}

impl Default for NativeBluetooth {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeBluetooth {
    fn with_parts(
        permissions: Permissions,
        central_factory: CentralFactory,
        server_factory: ServerFactory,
    ) -> Self {
        Self {
            inner: Arc::new(Inner::new(permissions, central_factory, server_factory)),
        }
    }
}

#[cfg(not(target_family = "wasm"))]
type Task = tokio::task::JoinHandle<()>;

#[cfg(not(target_family = "wasm"))]
fn spawn_task<F>(future: F) -> Result<Task, BluetoothError>
where
    F: Future<Output = ()> + Send + 'static,
{
    tokio::runtime::Handle::try_current()
        .map(|handle| handle.spawn(future))
        .map_err(|_| BluetoothError::new(ErrorKind::Backend))
}

#[cfg(target_family = "wasm")]
use web_task::{Task, spawn_task};

#[cfg(target_family = "wasm")]
mod web_task {
    use std::{
        future::{Future, pending},
        pin::Pin,
        sync::{
            Arc, Mutex, PoisonError,
            atomic::{AtomicBool, Ordering},
        },
        task::{Context, Poll},
    };

    use tokio::sync::oneshot;

    use crate::BluetoothError;

    pub(super) struct Task {
        abort: Mutex<Option<oneshot::Sender<()>>>,
        finished: Arc<AtomicBool>,
        done: oneshot::Receiver<()>,
    }

    impl Task {
        pub(super) fn abort(&self) {
            let abort = self
                .abort
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(abort) = abort {
                let _ = abort.send(());
            }
        }

        pub(super) fn is_finished(&self) -> bool {
            self.finished.load(Ordering::SeqCst)
        }
    }

    impl Future for Task {
        type Output = Result<(), oneshot::error::RecvError>;

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
            Pin::new(&mut self.done).poll(context)
        }
    }

    pub(super) fn spawn_task<F>(future: F) -> Result<Task, BluetoothError>
    where
        F: Future<Output = ()> + 'static,
    {
        let (abort, aborted) = oneshot::channel::<()>();
        let (finish, done) = oneshot::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        wasm_bindgen_futures::spawn_local(async move {
            tokio::select! {
                biased;
                () = async {
                    if aborted.await.is_err() {
                        pending::<()>().await;
                    }
                } => {}
                () = future => {}
            }
            flag.store(true, Ordering::SeqCst);
            let _ = finish.send(());
        });
        Ok(Task {
            abort: Mutex::new(Some(abort)),
            finished,
            done,
        })
    }
}

async fn adapter_pump(mut receiver: broadcast::Receiver<AdapterState>, events: Arc<Events>) {
    loop {
        match receiver.recv().await {
            Ok(state) => events.push(NativeBluetoothEvent::adapter_state(state)),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn connection_pump(mut receiver: broadcast::Receiver<ConnectionEvent>, events: Arc<Events>) {
    loop {
        match receiver.recv().await {
            Ok(event) => events.push(NativeBluetoothEvent::connection(event)),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

fn into_js(error: BluetoothError) -> JsError {
    let coded = JsError::Error(error.to_string()).with_code(error.code());
    match error.status() {
        Some(status) => coded.with("status", status),
        None => coded,
    }
}

fn native_device_info(device: DeviceInfo) -> NativeDeviceInfo {
    NativeDeviceInfo {
        id: device.id.as_str().to_owned(),
        name: device.name,
    }
}

fn to_request_options(
    options: NativeRequestDeviceOptions,
) -> Result<RequestDeviceOptions, JsError> {
    let uuids = |list: &[String]| {
        list.iter()
            .map(|uuid| parse_uuid(uuid))
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(RequestDeviceOptions {
        optional_services: uuids(&options.optional_services)?,
        filters: options
            .filters
            .into_iter()
            .map(|filter| {
                Ok(DeviceFilter {
                    service_uuids: uuids(&filter.service_uuids)?,
                    name: filter.name,
                    name_prefix: filter.name_prefix,
                })
            })
            .collect::<Result<Vec<_>, JsError>>()?,
    })
}

#[cfg_attr(target_os = "android", allow(dead_code))]
fn permission_error(error: PermissionsError) -> JsError {
    let kind = match error.kind() {
        nsh_permissions::ErrorKind::UnsupportedPlatform => ErrorKind::Unsupported,
        nsh_permissions::ErrorKind::Cancelled => ErrorKind::Cancelled,
        nsh_permissions::ErrorKind::Timeout => ErrorKind::Timeout,
        _ => ErrorKind::Backend,
    };
    into_js(BluetoothError::new(kind))
}

fn require_granted(status: Status) -> Result<(), BluetoothError> {
    if status == Status::Granted {
        Ok(())
    } else {
        Err(BluetoothError::new(ErrorKind::Unauthorized))
    }
}

fn adapter_state_name(state: AdapterState) -> &'static str {
    match state {
        AdapterState::Unknown => "unknown",
        AdapterState::Unsupported => "unsupported",
        AdapterState::Unauthorized => "unauthorized",
        AdapterState::PoweredOff => "poweredOff",
        AdapterState::Resetting => "resetting",
        AdapterState::On => "on",
    }
}

fn parse_uuid(input: &str) -> Result<Uuid, JsError> {
    Uuid::parse(input).map_err(into_js)
}

fn to_scan_filter(filter: NativeScanFilter) -> Result<ScanFilter, JsError> {
    Ok(ScanFilter {
        service_uuids: filter
            .service_uuids
            .iter()
            .map(|uuid| parse_uuid(uuid))
            .collect::<Result<Vec<_>, _>>()?,
        device_ids: filter.device_ids.into_iter().map(DeviceId::new).collect(),
    })
}

fn to_advertise_options(options: NativeAdvertiseOptions) -> Result<AdvertiseOptions, JsError> {
    Ok(AdvertiseOptions {
        local_name: options.local_name,
        service_uuids: options
            .service_uuids
            .iter()
            .map(|uuid| parse_uuid(uuid))
            .collect::<Result<Vec<_>, _>>()?,
    })
}

fn native_advertisement(advertisement: AdvertisementData) -> NativeAdvertisementData {
    NativeAdvertisementData {
        local_name: advertisement.local_name,
        manufacturer_data: advertisement.manufacturer_data,
        service_uuids: advertisement
            .service_uuids
            .iter()
            .map(|uuid| uuid.as_str().to_owned())
            .collect(),
        tx_power: advertisement.tx_power.map(i32::from),
    }
}

fn native_scan_result(result: ScanResult) -> NativeScanResult {
    NativeScanResult {
        id: result.id.as_str().to_owned(),
        name: result.name,
        rssi: result.rssi.map(i32::from),
        advertisement: native_advertisement(result.advertisement),
    }
}

fn native_descriptor(descriptor: Descriptor) -> NativeDescriptor {
    NativeDescriptor {
        uuid: descriptor.uuid.as_str().to_owned(),
        characteristic_uuid: descriptor.characteristic_uuid.as_str().to_owned(),
        service_uuid: descriptor.service_uuid.as_str().to_owned(),
        value: descriptor.value,
    }
}

fn native_characteristic(characteristic: Characteristic) -> NativeCharacteristic {
    NativeCharacteristic {
        uuid: characteristic.uuid.as_str().to_owned(),
        service_uuid: characteristic.service_uuid.as_str().to_owned(),
        properties: characteristic.properties.bits(),
        descriptors: characteristic
            .descriptors
            .into_iter()
            .map(native_descriptor)
            .collect(),
        value: characteristic.value,
    }
}

fn native_service(service: Service) -> NativeService {
    NativeService {
        uuid: service.uuid.as_str().to_owned(),
        primary: service.primary,
        characteristics: service
            .characteristics
            .into_iter()
            .map(native_characteristic)
            .collect(),
        included_services: service
            .included_services
            .iter()
            .map(|uuid| uuid.as_str().to_owned())
            .collect(),
    }
}

fn to_descriptor(descriptor: NativeDescriptor) -> Result<Descriptor, JsError> {
    Ok(Descriptor {
        uuid: parse_uuid(&descriptor.uuid)?,
        characteristic_uuid: parse_uuid(&descriptor.characteristic_uuid)?,
        service_uuid: parse_uuid(&descriptor.service_uuid)?,
        value: descriptor.value,
    })
}

fn to_characteristic(characteristic: NativeCharacteristic) -> Result<Characteristic, JsError> {
    Ok(Characteristic {
        uuid: parse_uuid(&characteristic.uuid)?,
        service_uuid: parse_uuid(&characteristic.service_uuid)?,
        properties: CharacteristicProperties::from_bits(characteristic.properties),
        descriptors: characteristic
            .descriptors
            .into_iter()
            .map(to_descriptor)
            .collect::<Result<Vec<_>, _>>()?,
        value: characteristic.value,
    })
}

fn to_service(service: NativeService) -> Result<Service, JsError> {
    Ok(Service {
        uuid: parse_uuid(&service.uuid)?,
        primary: service.primary,
        characteristics: service
            .characteristics
            .into_iter()
            .map(to_characteristic)
            .collect::<Result<Vec<_>, _>>()?,
        included_services: service
            .included_services
            .iter()
            .map(|uuid| parse_uuid(uuid))
            .collect::<Result<Vec<_>, _>>()?,
    })
}

fn native_gatt_request(request: GattRequest) -> NativeGattRequest {
    let (kind, offset, data, with_response) = match request.kind {
        GattRequestKind::Read { offset } => ("read".to_owned(), offset, None, None),
        GattRequestKind::Write {
            offset,
            data,
            with_response,
        } => ("write".to_owned(), offset, Some(data), Some(with_response)),
    };
    NativeGattRequest {
        service_uuid: request.service_uuid.as_str().to_owned(),
        characteristic_uuid: request.characteristic_uuid.as_str().to_owned(),
        kind,
        offset,
        data,
        with_response,
    }
}

fn subscription_key(id: &str, characteristic: &Characteristic) -> String {
    format!(
        "{}|{}|{}",
        id, characteristic.service_uuid, characteristic.uuid
    )
}

impl NativeBluetoothEvent {
    fn adapter_state(state: AdapterState) -> Self {
        Self {
            kind: "adapterState".to_owned(),
            adapter_state: Some(adapter_state_name(state).to_owned()),
            ..Self::empty()
        }
    }

    fn scan_result(scan_id: u64, result: ScanResult) -> Self {
        Self {
            kind: "scanResult".to_owned(),
            scan_id: Some(scan_id),
            scan_result: Some(native_scan_result(result)),
            ..Self::empty()
        }
    }

    fn scan_ended(scan_id: u64) -> Self {
        Self {
            kind: "scanEnded".to_owned(),
            scan_id: Some(scan_id),
            ..Self::empty()
        }
    }

    fn scan_failed(scan_id: u64, error: &BluetoothError) -> Self {
        Self {
            error_code: Some(error.code().to_owned()),
            ..Self::scan_ended(scan_id)
        }
    }

    fn connection(event: ConnectionEvent) -> Self {
        let (kind, id) = match event {
            ConnectionEvent::Connected(id) => ("connected", id),
            ConnectionEvent::Disconnected(id) => ("disconnected", id),
        };
        Self {
            kind: kind.to_owned(),
            device_id: Some(id.as_str().to_owned()),
            connected: Some(kind == "connected"),
            ..Self::empty()
        }
    }

    fn notification(device_id: &str, notification: ValueNotification) -> Self {
        Self {
            kind: "notification".to_owned(),
            notification: Some(NativeNotification {
                device_id: device_id.to_owned(),
                characteristic: native_characteristic(notification.characteristic),
                value: notification.value,
            }),
            ..Self::empty()
        }
    }

    fn gatt_request(request: GattRequest) -> Self {
        Self {
            kind: "gattRequest".to_owned(),
            request: Some(native_gatt_request(request)),
            ..Self::empty()
        }
    }

    fn empty() -> Self {
        Self {
            kind: String::new(),
            scan_id: None,
            adapter_state: None,
            scan_result: None,
            device_id: None,
            connected: None,
            notification: None,
            request: None,
            error_code: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use nsh_permissions::{FakeBackend, Permission};

    use super::*;
    use crate::{
        AdvertisementData, CharacteristicProperties, ConnectionEvent, FakeBackend as BluetoothFake,
        GattRequestKind, ValueNotification,
    };

    fn scan_result(id: &str) -> ScanResult {
        ScanResult {
            id: DeviceId::new(id),
            name: Some("watch".to_owned()),
            rssi: Some(-42),
            advertisement: AdvertisementData {
                local_name: Some("Watch".to_owned()),
                manufacturer_data: Some(vec![1, 2]),
                service_uuids: vec![Uuid::parse("180D").unwrap()],
                tx_power: Some(4),
            },
        }
    }

    fn characteristic() -> Characteristic {
        Characteristic {
            uuid: Uuid::parse("2A37").unwrap(),
            service_uuid: Uuid::parse("180D").unwrap(),
            properties: CharacteristicProperties::from_bits(0x12),
            descriptors: vec![Descriptor {
                uuid: Uuid::parse("2902").unwrap(),
                characteristic_uuid: Uuid::parse("2A37").unwrap(),
                service_uuid: Uuid::parse("180D").unwrap(),
                value: None,
            }],
            value: Some(vec![6]),
        }
    }

    fn service() -> Service {
        Service {
            uuid: Uuid::parse("180D").unwrap(),
            primary: true,
            characteristics: vec![characteristic()],
            included_services: vec![Uuid::parse("180F").unwrap()],
        }
    }

    fn fake_permissions() -> Permissions {
        Permissions::with_backend(Arc::new(FakeBackend::new()))
    }

    #[test]
    fn adapter_states_have_the_names_tsx_matches_on() {
        assert_eq!(adapter_state_name(AdapterState::Unknown), "unknown");
        assert_eq!(adapter_state_name(AdapterState::Unsupported), "unsupported");
        assert_eq!(
            adapter_state_name(AdapterState::Unauthorized),
            "unauthorized"
        );
        assert_eq!(adapter_state_name(AdapterState::PoweredOff), "poweredOff");
        assert_eq!(adapter_state_name(AdapterState::Resetting), "resetting");
        assert_eq!(adapter_state_name(AdapterState::On), "on");
    }

    #[test]
    fn a_scan_result_crosses_with_its_advertisement() {
        let native = native_scan_result(scan_result("watch"));
        assert_eq!(native.id, "watch");
        assert_eq!(native.name.as_deref(), Some("watch"));
        assert_eq!(native.rssi, Some(-42));
        assert_eq!(native.advertisement.local_name.as_deref(), Some("Watch"));
        assert_eq!(native.advertisement.manufacturer_data, Some(vec![1, 2]));
        assert_eq!(
            native.advertisement.service_uuids,
            vec!["0000180d-0000-1000-8000-00805f9b34fb"]
        );
        assert_eq!(native.advertisement.tx_power, Some(4));
    }

    #[test]
    fn services_and_characteristics_round_trip() {
        let native = native_service(service());
        let back = to_service(native).unwrap();
        assert_eq!(back, service());
        let native = native_characteristic(characteristic());
        let back = to_characteristic(native).unwrap();
        assert_eq!(back, characteristic());
        let descriptor = native_descriptor(characteristic().descriptors[0].clone());
        assert_eq!(
            to_descriptor(descriptor).unwrap(),
            characteristic().descriptors[0]
        );
    }

    #[test]
    fn a_bad_uuid_is_refused_before_the_call() {
        let error = to_service(NativeService {
            uuid: "nope".to_owned(),
            primary: true,
            characteristics: Vec::new(),
            included_services: Vec::new(),
        })
        .unwrap_err();
        assert_eq!(error.code(), Some("ERR_BLUETOOTH_INVALID_IDENTIFIERS"));
        let error = to_scan_filter(NativeScanFilter {
            service_uuids: vec!["180".to_owned()],
            device_ids: Vec::new(),
        })
        .unwrap_err();
        assert_eq!(error.code(), Some("ERR_BLUETOOTH_INVALID_IDENTIFIERS"));
    }

    #[test]
    fn scan_and_advertise_filters_parse_uuids() {
        let filter = to_scan_filter(NativeScanFilter {
            service_uuids: vec!["180D".to_owned()],
            device_ids: vec!["watch".to_owned()],
        })
        .unwrap();
        assert_eq!(filter.service_uuids, vec![Uuid::parse("180D").unwrap()]);
        assert_eq!(filter.device_ids, vec![DeviceId::new("watch")]);
        let options = to_advertise_options(NativeAdvertiseOptions {
            local_name: Some("watch".to_owned()),
            service_uuids: vec!["180F".to_owned()],
        })
        .unwrap();
        assert_eq!(options.local_name.as_deref(), Some("watch"));
        assert_eq!(options.service_uuids, vec![Uuid::parse("180F").unwrap()]);
    }

    #[test]
    fn events_are_tagged_with_their_payload() {
        let state = NativeBluetoothEvent::adapter_state(AdapterState::On);
        assert_eq!(state.kind, "adapterState");
        assert_eq!(state.adapter_state.as_deref(), Some("on"));
        assert!(state.scan_result.is_none());

        let scan = NativeBluetoothEvent::scan_result(7, scan_result("watch"));
        assert_eq!(scan.kind, "scanResult");
        assert_eq!(scan.scan_id, Some(7));
        assert_eq!(scan.scan_result.unwrap().id, "watch");

        let ended = NativeBluetoothEvent::scan_ended(7);
        assert_eq!(ended.kind, "scanEnded");
        assert_eq!(ended.scan_id, Some(7));
        assert!(ended.scan_result.is_none());

        let connected =
            NativeBluetoothEvent::connection(ConnectionEvent::Connected(DeviceId::new("watch")));
        assert_eq!(connected.kind, "connected");
        assert_eq!(connected.device_id.as_deref(), Some("watch"));
        assert_eq!(connected.connected, Some(true));

        let disconnected =
            NativeBluetoothEvent::connection(ConnectionEvent::Disconnected(DeviceId::new("watch")));
        assert_eq!(disconnected.kind, "disconnected");
        assert_eq!(disconnected.connected, Some(false));

        let notification = NativeBluetoothEvent::notification(
            "watch",
            ValueNotification {
                characteristic: characteristic(),
                value: vec![7],
            },
        );
        assert_eq!(notification.kind, "notification");
        let notification = notification.notification.unwrap();
        assert_eq!(notification.device_id, "watch");
        assert_eq!(notification.value, vec![7]);

        let request = NativeBluetoothEvent::gatt_request(GattRequest {
            service_uuid: Uuid::parse("180D").unwrap(),
            characteristic_uuid: Uuid::parse("2A37").unwrap(),
            kind: GattRequestKind::Write {
                offset: 2,
                data: vec![1, 2],
                with_response: false,
            },
        });
        assert_eq!(request.kind, "gattRequest");
        let request = request.request.unwrap();
        assert_eq!(request.kind, "write");
        assert_eq!(request.offset, 2);
        assert_eq!(request.data, Some(vec![1, 2]));
        assert_eq!(request.with_response, Some(false));
    }

    fn event(kind: &str) -> NativeBluetoothEvent {
        NativeBluetoothEvent {
            kind: kind.to_owned(),
            ..NativeBluetoothEvent::empty()
        }
    }

    #[tokio::test]
    async fn events_come_out_in_order_and_stop_resolves_a_wait() {
        let events = Arc::new(Events::default());
        events.push(event("a"));
        events.push(event("b"));
        assert_eq!(events.next().await.unwrap().kind, "a");
        assert_eq!(events.next().await.unwrap().kind, "b");

        let reader = tokio::spawn({
            let events = events.clone();
            async move { events.next().await }
        });
        tokio::task::yield_now().await;
        events.stop();
        assert!(reader.await.unwrap().is_none());
        events.push(event("fresh"));
        assert_eq!(events.next().await.unwrap().kind, "fresh");
    }

    #[tokio::test]
    async fn a_stop_before_a_read_returns_none_without_waiting() {
        let events = Events::default();
        events.stop();
        let answer = tokio::time::timeout(Duration::from_millis(50), events.next()).await;
        assert!(matches!(answer, Ok(None)));
    }

    #[test]
    fn permission_errors_keep_their_meaning() {
        assert_eq!(
            permission_error(PermissionsError::new(
                nsh_permissions::ErrorKind::UnsupportedPlatform
            ))
            .code(),
            Some("ERR_BLUETOOTH_UNSUPPORTED")
        );
        assert_eq!(
            permission_error(PermissionsError::new(nsh_permissions::ErrorKind::Cancelled)).code(),
            Some("ERR_BLUETOOTH_CANCELLED")
        );
        assert_eq!(
            permission_error(PermissionsError::new(nsh_permissions::ErrorKind::Timeout)).code(),
            Some("ERR_BLUETOOTH_TIMEOUT")
        );
        assert_eq!(
            permission_error(PermissionsError::new(nsh_permissions::ErrorKind::Backend)).code(),
            Some("ERR_BLUETOOTH_BACKEND")
        );
        assert!(require_granted(Status::Granted).is_ok());
        for status in [
            Status::Denied,
            Status::PermanentlyDenied,
            Status::Limited,
            Status::Restricted,
        ] {
            assert_eq!(
                require_granted(status).unwrap_err().kind(),
                ErrorKind::Unauthorized
            );
        }
    }

    #[tokio::test]
    async fn constructing_and_checking_permission_does_not_make_a_central() {
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = BluetoothFake::new();
        let counted = calls.clone();
        let inner = Inner::new(
            fake_permissions(),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Central::new(fake.clone())
            }),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        inner.ensure_permission().await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "the gate touched the radio"
        );
        let central = inner.central().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(central.is_supported().await);
        let again = inner.central().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(again.is_supported().await);
    }

    #[tokio::test]
    async fn a_permission_denial_stops_before_the_radio() {
        let permissions = FakeBackend::new();
        permissions.set_request_answer(Permission::Bluetooth, Ok(Status::PermanentlyDenied));
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = BluetoothFake::new();
        let counted = calls.clone();
        let inner = Inner::new(
            Permissions::with_backend(Arc::new(permissions)),
            Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Central::new(fake.clone())
            }),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        );
        let outcome = inner.central().await;
        if cfg!(any(target_vendor = "apple", target_os = "android")) {
            let error = match outcome {
                Err(error) => error,
                Ok(_) => panic!("a denied permission produced a central"),
            };
            assert_eq!(error.code(), Some("ERR_BLUETOOTH_UNAUTHORIZED"));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        } else {
            assert!(outcome.is_ok());
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn start_events_forwards_adapter_changes() {
        let fake = BluetoothFake::new();
        let inner = Inner::new(
            fake_permissions(),
            Arc::new({
                let fake = fake.clone();
                move || Central::new(fake.clone())
            }),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        );
        inner.start_events().await.unwrap();
        fake.set_adapter_state(AdapterState::PoweredOff);
        let event = tokio::time::timeout(Duration::from_secs(1), inner.events.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.kind, "adapterState");
        assert_eq!(event.adapter_state.as_deref(), Some("poweredOff"));
        inner.stop_events().await;
    }

    #[tokio::test]
    async fn start_scan_forwards_results_and_stop_ends_the_pump() {
        let fake = BluetoothFake::new();
        let inner = Inner::new(
            fake_permissions(),
            Arc::new({
                let fake = fake.clone();
                move || Central::new(fake.clone())
            }),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        );
        inner.start_scan(7, ScanFilter::default()).await.unwrap();
        fake.add_scanned_device(scan_result("watch"));
        let event = tokio::time::timeout(Duration::from_secs(1), inner.events.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.kind, "scanResult");
        assert_eq!(event.scan_id, Some(7));
        assert_eq!(event.scan_result.unwrap().id, "watch");
        inner.stop_scan().await.unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(1), inner.events.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ended.kind, "scanEnded");
        assert_eq!(ended.scan_id, Some(7));
        assert!(inner.start_scan(8, ScanFilter::default()).await.is_ok());
        inner.stop_scan().await.unwrap();
    }

    #[tokio::test]
    async fn stop_events_stops_an_active_scan_and_ends_the_queue() {
        let fake = BluetoothFake::new();
        let inner = Inner::new(
            fake_permissions(),
            Arc::new({
                let fake = fake.clone();
                move || Central::new(fake.clone())
            }),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        );
        inner.start_scan(11, ScanFilter::default()).await.unwrap();
        inner.stop_events().await;
        let answer = tokio::time::timeout(Duration::from_millis(50), inner.events.next()).await;
        assert!(matches!(answer, Ok(None)));
        assert!(inner.start_scan(12, ScanFilter::default()).await.is_ok());
        inner.stop_scan().await.unwrap();
    }

    #[tokio::test]
    async fn a_subscription_forwards_notifications_and_unsubscribe_stops_it() {
        let fake = BluetoothFake::new();
        fake.add_scanned_device(scan_result("watch"));
        fake.set_services(&DeviceId::new("watch"), vec![service()]);
        let inner = Inner::new(
            fake_permissions(),
            Arc::new({
                let fake = fake.clone();
                move || Central::new(fake.clone())
            }),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        );
        inner
            .central()
            .await
            .unwrap()
            .device(&DeviceId::new("watch"))
            .connect(ConnectOptions::default())
            .await
            .unwrap();
        inner
            .central()
            .await
            .unwrap()
            .device(&DeviceId::new("watch"))
            .discover_services()
            .await
            .unwrap();
        inner
            .subscribe("watch", native_characteristic(characteristic()))
            .await
            .unwrap();
        fake.inject_notification(&DeviceId::new("watch"), characteristic(), vec![9]);
        let event = tokio::time::timeout(Duration::from_secs(1), inner.events.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.kind, "notification");
        assert_eq!(event.notification.unwrap().value, vec![9]);
        inner
            .unsubscribe("watch", native_characteristic(characteristic()))
            .await
            .unwrap();
        assert!(
            inner
                .subscriptions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        inner.stop_events().await;
    }

    fn inner_with(permissions: Permissions, fake: Arc<BluetoothFake>) -> Inner {
        Inner::new(
            permissions,
            Arc::new(move || Central::new(fake.clone())),
            Arc::new(|| Err(BluetoothError::new(ErrorKind::Unsupported))),
        )
    }

    #[tokio::test]
    async fn an_os_without_bluetooth_permission_reports_granted() {
        let permissions = FakeBackend::new();
        permissions.set_request_answer(Permission::Bluetooth, Ok(Status::PermanentlyDenied));
        let inner = inner_with(
            Permissions::with_backend(Arc::new(permissions)),
            BluetoothFake::new(),
        );
        let status = inner.permission(true).await.unwrap();
        if cfg!(any(target_vendor = "apple", target_os = "android")) {
            assert_eq!(status, Status::PermanentlyDenied);
        } else {
            assert_eq!(status, Status::Granted);
            assert_eq!(inner.permission(false).await.unwrap(), Status::Granted);
        }
    }

    #[tokio::test]
    async fn a_cancel_that_arrives_before_the_radio_still_cancels() {
        let fake = BluetoothFake::new();
        fake.add_scanned_device(scan_result("watch"));
        let inner = inner_with(fake_permissions(), fake.clone());
        inner.central().await.unwrap();
        let generation = inner.cancel_generation("watch");
        inner.cancel_connect("watch").unwrap();
        assert_ne!(inner.cancel_generation("watch"), generation);
        inner
            .connect("watch", NativeConnectOptions::default())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_failed_scan_ends_with_its_code() {
        let fake = BluetoothFake::new();
        let inner = inner_with(fake_permissions(), fake.clone());
        inner.start_scan(3, ScanFilter::default()).await.unwrap();
        fake.fail_scan(BluetoothError::new(ErrorKind::ScanStartFailed));
        let ended = tokio::time::timeout(Duration::from_secs(1), inner.events.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ended.kind, "scanEnded");
        assert_eq!(
            ended.error_code.as_deref(),
            Some("ERR_BLUETOOTH_SCAN_START_FAILED")
        );
    }

    #[test]
    fn a_platform_status_reaches_the_js_error() {
        let error = into_js(BluetoothError::new(ErrorKind::ConnectFailed).with_status(133));
        let JsError::Fields(fields) = error else {
            panic!("no properties on the error")
        };
        assert_eq!(
            fields.field("status").and_then(|status| status.as_i64()),
            Some(133)
        );
    }

    #[test]
    fn spawning_without_a_runtime_is_a_coded_failure() {
        let error = spawn_task(async {}).unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_BACKEND");
    }
}
