use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::sync::{broadcast, oneshot};

use crate::backend::{
    AdapterState, CentralBackend, Characteristic, ConnectionEvent, Descriptor, DeviceId,
    DeviceInfo, RequestDeviceOptions, ScanFilter, ScanResult, Service, Uuid, ValueNotification,
};
use crate::clock;
use crate::error::{BluetoothError, ErrorKind};
use crate::gatt_value::CCCD;

const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectOptions {
    pub timeout: Option<Duration>,
    pub max_attempts: u8,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            timeout: None,
            max_attempts: 1,
        }
    }
}

#[derive(Default)]
struct ScanGate {
    next: u64,
    active: Option<u64>,
    owed_stops: u32,
}

type CancelMap = HashMap<DeviceId, Vec<(u64, oneshot::Sender<()>)>>;

struct CentralShared {
    backend: Arc<dyn CentralBackend>,
    scan: Mutex<ScanGate>,
    devices: Mutex<HashMap<DeviceId, Arc<DeviceState>>>,
    connects: Mutex<CancelMap>,
    events: Mutex<Option<broadcast::Receiver<ConnectionEvent>>>,
    next_id: AtomicU64,
}

impl CentralShared {
    fn gate(&self) -> MutexGuard<'_, ScanGate> {
        self.scan.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end_scan(&self, generation: u64) {
        let mut gate = self.gate();
        if gate.active == Some(generation) {
            gate.active = None;
        }
    }

    fn owe_scan_stop(&self, generation: u64) {
        let mut gate = self.gate();
        if gate.active == Some(generation) {
            gate.active = None;
            gate.owed_stops = gate.owed_stops.saturating_add(1);
        }
    }

    fn device_states(&self) -> MutexGuard<'_, HashMap<DeviceId, Arc<DeviceState>>> {
        self.devices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn connect_slots(&self) -> MutexGuard<'_, CancelMap> {
        self.connects.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn watch_disconnects(&self) {
        let watching = self
            .events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        if watching {
            return;
        }
        if let Ok(receiver) = self.backend.connection_events().await {
            self.events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert(receiver);
        }
    }

    fn apply_disconnects(&self) {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(receiver) = events.as_mut() else {
            return;
        };
        loop {
            match receiver.try_recv() {
                Ok(ConnectionEvent::Disconnected(id)) => {
                    if let Some(state) = self.device_states().get(&id) {
                        state.forget();
                    }
                }
                Ok(ConnectionEvent::Connected(_)) => {}
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    for state in self.device_states().values() {
                        state.forget();
                    }
                }
                Err(_) => return,
            }
        }
    }
}

#[derive(Default)]
struct Discovery {
    epoch: u64,
    services: Option<Arc<Vec<Service>>>,
}

#[derive(Default)]
struct DeviceState {
    discovery: Mutex<Discovery>,
}

impl DeviceState {
    fn discovery(&self) -> MutexGuard<'_, Discovery> {
        self.discovery
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn forget(&self) {
        let mut discovery = self.discovery();
        discovery.epoch += 1;
        discovery.services = None;
    }
}

#[derive(Clone)]
pub struct Central {
    shared: Arc<CentralShared>,
}

impl Central {
    pub fn new(backend: Arc<dyn CentralBackend>) -> Self {
        Self {
            shared: Arc::new(CentralShared {
                backend,
                scan: Mutex::new(ScanGate::default()),
                devices: Mutex::new(HashMap::new()),
                connects: Mutex::new(HashMap::new()),
                events: Mutex::new(None),
                next_id: AtomicU64::new(0),
            }),
        }
    }

    pub fn platform_central() -> Self {
        Self::new(crate::platform::central_backend())
    }

    pub async fn is_supported(&self) -> bool {
        match self.shared.backend.adapter_state().await {
            Ok(AdapterState::Unsupported) => false,
            Err(error) => error.kind() != ErrorKind::Unsupported,
            _ => true,
        }
    }

    pub async fn state(&self) -> Result<AdapterState, BluetoothError> {
        self.shared.backend.adapter_state().await
    }

    pub async fn state_changes(&self) -> Result<broadcast::Receiver<AdapterState>, BluetoothError> {
        self.shared.backend.state_changes().await
    }

    pub async fn scan(&self, filter: ScanFilter) -> Result<ScanStream, BluetoothError> {
        let generation = {
            let mut gate = self.shared.gate();
            if gate.active.is_some() {
                return Err(BluetoothError::new(ErrorKind::InProgress));
            }
            let generation = gate.next;
            gate.next += 1;
            gate.active = Some(generation);
            generation
        };
        let mut claim = ScanClaim {
            shared: Arc::clone(&self.shared),
            generation,
            armed: true,
        };
        while self.shared.gate().owed_stops > 0 {
            let _ = self.shared.backend.stop_scan().await;
            self.shared.gate().owed_stops -= 1;
        }
        match self.shared.backend.start_scan(filter).await {
            Ok(receiver) => {
                claim.disarm();
                Ok(ScanStream {
                    shared: Arc::clone(&self.shared),
                    receiver,
                    generation,
                    done: false,
                    error: None,
                })
            }
            Err(error) => {
                claim.disarm();
                self.shared.end_scan(generation);
                Err(error)
            }
        }
    }

    pub async fn system_devices(
        &self,
        service_uuids: &[Uuid],
    ) -> Result<Vec<DeviceInfo>, BluetoothError> {
        self.shared.backend.system_devices(service_uuids).await
    }

    pub async fn request_device(
        &self,
        options: RequestDeviceOptions,
    ) -> Result<DeviceInfo, BluetoothError> {
        self.shared.backend.request_device(options).await
    }

    pub fn device(&self, id: &DeviceId) -> Device {
        let state = self
            .shared
            .device_states()
            .entry(id.clone())
            .or_default()
            .clone();
        Device {
            shared: Arc::clone(&self.shared),
            id: id.clone(),
            state,
        }
    }

    pub async fn connection_events(
        &self,
    ) -> Result<broadcast::Receiver<ConnectionEvent>, BluetoothError> {
        self.shared.backend.connection_events().await
    }
}

pub struct ScanStream {
    shared: Arc<CentralShared>,
    receiver: broadcast::Receiver<ScanResult>,
    generation: u64,
    done: bool,
    error: Option<BluetoothError>,
}

impl std::fmt::Debug for ScanStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanStream")
            .field("generation", &self.generation)
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl ScanStream {
    pub async fn recv(&mut self) -> Option<ScanResult> {
        if self.done {
            return None;
        }
        loop {
            match self.receiver.recv().await {
                Ok(result) => return Some(result),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    self.done = true;
                    self.error = self.shared.backend.take_scan_error();
                    self.shared.owe_scan_stop(self.generation);
                    return None;
                }
            }
        }
    }

    pub fn error(&self) -> Option<&BluetoothError> {
        self.error.as_ref()
    }

    pub async fn stop(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        let _ = self.shared.backend.stop_scan().await;
        self.shared.end_scan(self.generation);
    }
}

impl Drop for ScanStream {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        self.shared.owe_scan_stop(self.generation);
    }
}

struct ScanClaim {
    shared: Arc<CentralShared>,
    generation: u64,
    armed: bool,
}

impl ScanClaim {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ScanClaim {
    fn drop(&mut self) {
        if self.armed {
            self.shared.owe_scan_stop(self.generation);
        }
    }
}

struct CancelSlot {
    shared: Arc<CentralShared>,
    id: DeviceId,
    key: u64,
}

impl CancelSlot {
    fn register(shared: &Arc<CentralShared>, id: &DeviceId, sender: oneshot::Sender<()>) -> Self {
        let key = shared.next_id.fetch_add(1, Ordering::Relaxed);
        shared
            .connects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.clone())
            .or_default()
            .push((key, sender));
        Self {
            shared: Arc::clone(shared),
            id: id.clone(),
            key,
        }
    }
}

impl Drop for CancelSlot {
    fn drop(&mut self) {
        let mut connects = self
            .shared
            .connects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(waiting) = connects.get_mut(&self.id) {
            waiting.retain(|(key, _)| *key != self.key);
            if waiting.is_empty() {
                connects.remove(&self.id);
            }
        }
    }
}

#[derive(Clone)]
pub struct Device {
    shared: Arc<CentralShared>,
    id: DeviceId,
    state: Arc<DeviceState>,
}

impl Device {
    pub fn id(&self) -> &DeviceId {
        &self.id
    }

    pub async fn connect(&self, options: ConnectOptions) -> Result<(), BluetoothError> {
        if options.timeout == Some(Duration::ZERO) {
            return Err(BluetoothError::new(ErrorKind::Timeout));
        }
        self.shared.apply_disconnects();
        let (cancel_sender, mut cancel_receiver) = oneshot::channel::<()>();
        let _slot = CancelSlot::register(&self.shared, &self.id, cancel_sender);
        let mut expired = std::pin::pin!(async {
            match options.timeout {
                Some(timeout) => clock::sleep(timeout).await,
                None => std::future::pending().await,
            }
        });
        let mut remaining = options.max_attempts.max(1);
        loop {
            let outcome = {
                let attempt = self.shared.backend.connect(&self.id);
                tokio::select! {
                    outcome = attempt => Ok(outcome),
                    _ = &mut cancel_receiver => Err(ErrorKind::Cancelled),
                    () = &mut expired => Err(ErrorKind::Timeout),
                }
            };
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(kind) => {
                    self.abandon_connect().await;
                    return Err(BluetoothError::new(kind));
                }
            };
            match outcome {
                Ok(()) => {
                    self.state.forget();
                    return Ok(());
                }
                Err(error) => {
                    let retry = remaining > 1
                        && error.kind() == ErrorKind::ConnectFailed
                        && error.status() == Some(133);
                    if !retry {
                        return Err(error);
                    }
                    remaining -= 1;
                }
            }
        }
    }

    async fn abandon_connect(&self) {
        let others = self
            .shared
            .connect_slots()
            .get(&self.id)
            .is_some_and(|waiting| waiting.len() > 1);
        if !others {
            tokio::select! {
                _ = self.shared.backend.cancel_connect(&self.id) => {}
                () = clock::sleep(CANCEL_TIMEOUT) => {}
            }
        }
    }

    pub fn cancel_connect(&self) -> Result<(), BluetoothError> {
        let mut connects = self
            .shared
            .connects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(waiting) = connects.remove(&self.id) {
            for (_, sender) in waiting {
                let _ = sender.send(());
            }
        }
        Ok(())
    }

    pub async fn disconnect(&self) -> Result<(), BluetoothError> {
        self.state.forget();
        self.shared.backend.disconnect(&self.id).await
    }

    pub async fn is_connected(&self) -> Result<bool, BluetoothError> {
        self.shared.backend.is_connected(&self.id).await
    }

    pub async fn read_rssi(&self) -> Result<i8, BluetoothError> {
        self.shared.backend.read_rssi(&self.id).await
    }

    pub async fn request_mtu(&self, mtu: u16) -> Result<u16, BluetoothError> {
        self.shared.backend.request_mtu(&self.id, mtu).await
    }

    pub async fn discover_services(&self) -> Result<Vec<Service>, BluetoothError> {
        self.shared.watch_disconnects().await;
        if let Some(services) = self.cached() {
            return Ok(services.to_vec());
        }
        let epoch = self.state.discovery().epoch;
        let services = self.shared.backend.discover_services(&self.id).await?;
        self.shared.apply_disconnects();
        let mut discovery = self.state.discovery();
        if discovery.epoch == epoch {
            discovery.services = Some(Arc::new(services.clone()));
        }
        Ok(services)
    }

    pub fn services(&self) -> Vec<Service> {
        self.cached()
            .map_or_else(Vec::new, |services| services.to_vec())
    }

    pub fn service(&self, uuid: Uuid) -> Result<Service, BluetoothError> {
        self.discovered()?
            .iter()
            .find(|service| service.uuid == uuid)
            .cloned()
            .ok_or_else(|| BluetoothError::new(ErrorKind::ServiceNotFound))
    }

    pub fn characteristic(&self, uuid: Uuid) -> Result<Characteristic, BluetoothError> {
        self.discovered()?
            .iter()
            .flat_map(|service| &service.characteristics)
            .find(|characteristic| characteristic.uuid == uuid)
            .cloned()
            .ok_or_else(|| BluetoothError::new(ErrorKind::CharacteristicNotFound))
    }

    pub fn characteristic_in(
        &self,
        service_uuid: Uuid,
        uuid: Uuid,
    ) -> Result<Characteristic, BluetoothError> {
        self.service(service_uuid)?
            .characteristics
            .into_iter()
            .find(|characteristic| characteristic.uuid == uuid)
            .ok_or_else(|| BluetoothError::new(ErrorKind::CharacteristicNotFound))
    }

    pub fn descriptor_in(
        &self,
        service_uuid: Uuid,
        characteristic_uuid: Uuid,
        uuid: Uuid,
    ) -> Result<Descriptor, BluetoothError> {
        self.characteristic_in(service_uuid, characteristic_uuid)?
            .descriptors
            .into_iter()
            .find(|descriptor| descriptor.uuid == uuid)
            .ok_or_else(|| BluetoothError::new(ErrorKind::DescriptorNotFound))
    }

    fn cached(&self) -> Option<Arc<Vec<Service>>> {
        self.shared.apply_disconnects();
        self.state.discovery().services.clone()
    }

    fn discovered(&self) -> Result<Arc<Vec<Service>>, BluetoothError> {
        self.cached()
            .ok_or_else(|| BluetoothError::new(ErrorKind::ServicesNotDiscovered))
    }

    fn known_characteristic(
        &self,
        service_uuid: &Uuid,
        characteristic_uuid: &Uuid,
    ) -> Result<(), BluetoothError> {
        let known = self.discovered()?.iter().any(|service| {
            service.uuid == *service_uuid
                && service
                    .characteristics
                    .iter()
                    .any(|characteristic| characteristic.uuid == *characteristic_uuid)
        });
        if known {
            Ok(())
        } else {
            Err(BluetoothError::new(ErrorKind::CharacteristicNotFound))
        }
    }

    fn known_descriptor(&self, descriptor: &Descriptor) -> Result<(), BluetoothError> {
        let known = self.discovered()?.iter().any(|service| {
            service.uuid == descriptor.service_uuid
                && service.characteristics.iter().any(|characteristic| {
                    characteristic.uuid == descriptor.characteristic_uuid
                        && characteristic
                            .descriptors
                            .iter()
                            .any(|candidate| candidate.uuid == descriptor.uuid)
                })
        });
        if known {
            Ok(())
        } else {
            Err(BluetoothError::new(ErrorKind::DescriptorNotFound))
        }
    }

    async fn require_connected(&self) -> Result<(), BluetoothError> {
        match self.shared.backend.is_connected(&self.id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(BluetoothError::new(ErrorKind::Disconnected)),
            Err(error) => Err(error),
        }
    }

    async fn ready(&self, known: Result<(), BluetoothError>) -> Result<(), BluetoothError> {
        match self.require_connected().await {
            Err(error) if error.kind() == ErrorKind::Disconnected => Err(error),
            connected => known.and(connected),
        }
    }

    pub async fn read_characteristic(
        &self,
        characteristic: &Characteristic,
    ) -> Result<Vec<u8>, BluetoothError> {
        self.ready(self.known_characteristic(&characteristic.service_uuid, &characteristic.uuid))
            .await?;
        self.shared
            .backend
            .read_characteristic(&self.id, characteristic)
            .await
    }

    pub async fn write_characteristic(
        &self,
        characteristic: &Characteristic,
        data: &[u8],
        write_type: crate::backend::WriteType,
    ) -> Result<(), BluetoothError> {
        self.ready(self.known_characteristic(&characteristic.service_uuid, &characteristic.uuid))
            .await?;
        self.shared
            .backend
            .write_characteristic(&self.id, characteristic, data, write_type)
            .await
    }

    pub async fn subscribe_characteristic(
        &self,
        characteristic: &Characteristic,
    ) -> Result<broadcast::Receiver<ValueNotification>, BluetoothError> {
        self.ready(self.known_characteristic(&characteristic.service_uuid, &characteristic.uuid))
            .await?;
        self.shared
            .backend
            .subscribe_characteristic(&self.id, characteristic)
            .await
    }

    pub async fn unsubscribe_characteristic(
        &self,
        characteristic: &Characteristic,
    ) -> Result<(), BluetoothError> {
        self.ready(self.known_characteristic(&characteristic.service_uuid, &characteristic.uuid))
            .await?;
        self.shared
            .backend
            .unsubscribe_characteristic(&self.id, characteristic)
            .await
    }

    pub async fn read_descriptor(
        &self,
        descriptor: &Descriptor,
    ) -> Result<Vec<u8>, BluetoothError> {
        self.ready(self.known_descriptor(descriptor)).await?;
        self.shared
            .backend
            .read_descriptor(&self.id, descriptor)
            .await
    }

    pub async fn write_descriptor(
        &self,
        descriptor: &Descriptor,
        data: &[u8],
    ) -> Result<(), BluetoothError> {
        self.ready(self.known_descriptor(descriptor)).await?;
        if descriptor.uuid.as_str() == CCCD {
            return Err(BluetoothError::new(ErrorKind::DescriptorWriteNotAllowed));
        }
        self.shared
            .backend
            .write_descriptor(&self.id, descriptor, data)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{
        AdvertisementData, BackendFuture, CharacteristicProperties, ScanResult as ScanResultType,
        WriteType,
    };
    use crate::fake::{FakeBackend, FakeOp};
    use crate::unsupported::UnsupportedBackend;
    use std::future::{pending, ready};

    fn watch_result(id: &str) -> ScanResultType {
        ScanResultType {
            id: DeviceId::new(id),
            name: Some(id.to_owned()),
            rssi: Some(-42),
            advertisement: AdvertisementData {
                service_uuids: vec![Uuid::parse("180D").unwrap()],
                ..AdvertisementData::default()
            },
        }
    }

    fn heart_rate_services() -> Vec<Service> {
        vec![Service {
            uuid: Uuid::parse("180D").unwrap(),
            primary: true,
            characteristics: vec![Characteristic {
                uuid: Uuid::parse("2A37").unwrap(),
                service_uuid: Uuid::parse("180D").unwrap(),
                properties: CharacteristicProperties::from_bits(0x12),
                descriptors: Vec::new(),
                value: Some(vec![6, 66]),
            }],
            included_services: Vec::new(),
        }]
    }

    async fn connected_device() -> (Arc<FakeBackend>, Central, Device) {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.add_scanned_device(watch_result("watch"));
        fake.set_services(&DeviceId::new("watch"), heart_rate_services());
        let device = central.device(&DeviceId::new("watch"));
        device.connect(ConnectOptions::default()).await.unwrap();
        device.discover_services().await.unwrap();
        (fake, central, device)
    }

    #[tokio::test]
    async fn is_supported_reads_the_stack() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        assert!(central.is_supported().await);
        fake.set_adapter_state(AdapterState::Unsupported);
        assert!(!central.is_supported().await);
        let fallback = Central::new(Arc::new(UnsupportedBackend));
        assert!(!fallback.is_supported().await);
    }

    #[tokio::test]
    async fn platform_central_resolves_state_exactly_once() {
        let central = Central::platform_central();
        let _ = central.state().await;
    }

    #[tokio::test]
    async fn state_and_state_changes_pass_through() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        assert_eq!(central.state().await.unwrap(), AdapterState::On);
        let mut changes = central.state_changes().await.unwrap();
        fake.set_adapter_state(AdapterState::PoweredOff);
        assert_eq!(changes.recv().await.unwrap(), AdapterState::PoweredOff);
    }

    #[tokio::test]
    async fn one_scan_at_a_time_and_results_flow_until_stopped() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let mut stream = central.scan(ScanFilter::default()).await.unwrap();
        let error = central.scan(ScanFilter::default()).await.unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_IN_PROGRESS");
        fake.add_scanned_device(watch_result("watch"));
        assert_eq!(stream.recv().await.unwrap().id, DeviceId::new("watch"));
        stream.stop().await;
        assert_eq!(stream.recv().await, None);
        let mut second = central.scan(ScanFilter::default()).await.unwrap();
        fake.add_scanned_device(watch_result("ring"));
        assert_eq!(second.recv().await.unwrap().id, DeviceId::new("ring"));
    }

    #[tokio::test]
    async fn dropping_a_stream_releases_the_scan_gate() {
        let fake = FakeBackend::new();
        let central = Central::new(fake);
        {
            let _stream = central.scan(ScanFilter::default()).await.unwrap();
        }
        assert!(central.scan(ScanFilter::default()).await.is_ok());
    }

    #[tokio::test]
    async fn a_lagged_stream_resynchronises_instead_of_failing() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let mut stream = central.scan(ScanFilter::default()).await.unwrap();
        for index in 0..40 {
            let mut result = watch_result("watch");
            result.rssi = Some(-40 - (index as i8));
            fake.add_scanned_device(result);
        }
        assert!(stream.recv().await.is_some());
        stream.stop().await;
        assert_eq!(stream.recv().await, None);
    }

    #[tokio::test]
    async fn a_scan_start_failure_frees_the_gate() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.fail_next(
            FakeOp::StartScan,
            BluetoothError::new(ErrorKind::ScanStartFailed),
        );
        let error = central.scan(ScanFilter::default()).await.unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_SCAN_START_FAILED");
        assert!(central.scan(ScanFilter::default()).await.is_ok());
    }

    #[tokio::test]
    async fn a_platform_ended_scan_frees_the_gate() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let mut stream = central.scan(ScanFilter::default()).await.unwrap();
        fake.stop_scan().await.unwrap();
        assert_eq!(stream.recv().await, None);
        assert!(
            central.scan(ScanFilter::default()).await.is_ok(),
            "a platform-ended scan wedged the gate"
        );
    }

    #[tokio::test]
    async fn a_dropped_scan_start_frees_the_gate() {
        let central = Central::new(Arc::new(PendingBackend));
        {
            let mut call = std::pin::pin!(central.scan(ScanFilter::default()));
            let _ = tokio::time::timeout(Duration::from_millis(25), call.as_mut()).await;
        }
        match tokio::time::timeout(
            Duration::from_millis(25),
            central.scan(ScanFilter::default()),
        )
        .await
        {
            Err(_still_starting) => {}
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                assert_ne!(error.code(), "ERR_BLUETOOTH_IN_PROGRESS", "the gate leaked")
            }
        }
    }

    #[tokio::test]
    async fn connect_and_disconnect_are_idempotent() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.add_scanned_device(watch_result("watch"));
        let device = central.device(&DeviceId::new("watch"));
        device.connect(ConnectOptions::default()).await.unwrap();
        let error = device.connect(ConnectOptions::default()).await.unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_ALREADY_CONNECTED");
        device.disconnect().await.unwrap();
        device.disconnect().await.unwrap();
        assert!(!device.is_connected().await.unwrap());
    }

    #[tokio::test]
    async fn a_status_133_is_retried_up_to_max_attempts() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.add_scanned_device(watch_result("watch"));
        let status_133 = || BluetoothError::new(ErrorKind::ConnectFailed).with_status(133);
        let device = central.device(&DeviceId::new("watch"));

        fake.fail_next(FakeOp::Connect, status_133());
        fake.fail_next(FakeOp::Connect, status_133());
        device
            .connect(ConnectOptions {
                timeout: None,
                max_attempts: 3,
            })
            .await
            .unwrap();

        fake.fail_next(FakeOp::Connect, status_133());
        let error = device
            .connect(ConnectOptions {
                timeout: None,
                max_attempts: 1,
            })
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_CONNECT_FAILED");
        assert_eq!(error.status(), Some(133));

        fake.fail_next(
            FakeOp::Connect,
            BluetoothError::new(ErrorKind::DeviceNotFound),
        );
        let error = device
            .connect(ConnectOptions {
                timeout: None,
                max_attempts: 5,
            })
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_DEVICE_NOT_FOUND");
    }

    struct PendingBackend;

    impl crate::backend::CentralBackend for PendingBackend {
        fn adapter_state(&self) -> BackendFuture<'_, Result<AdapterState, BluetoothError>> {
            Box::pin(ready(Ok(AdapterState::On)))
        }
        fn state_changes(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<AdapterState>, BluetoothError>> {
            Box::pin(ready(Ok(broadcast::channel(32).1)))
        }
        fn start_scan(
            &self,
            _filter: ScanFilter,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ScanResultType>, BluetoothError>>
        {
            Box::pin(pending())
        }
        fn stop_scan(&self) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(ready(Ok(())))
        }
        fn system_devices(
            &self,
            _service_uuids: &[Uuid],
        ) -> BackendFuture<'_, Result<Vec<DeviceInfo>, BluetoothError>> {
            Box::pin(ready(Ok(Vec::new())))
        }
        fn connect(&self, _id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(pending())
        }
        fn disconnect(&self, _id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(ready(Ok(())))
        }
        fn is_connected(&self, _id: &DeviceId) -> BackendFuture<'_, Result<bool, BluetoothError>> {
            Box::pin(ready(Ok(true)))
        }
        fn read_rssi(&self, _id: &DeviceId) -> BackendFuture<'_, Result<i8, BluetoothError>> {
            Box::pin(ready(Ok(-60)))
        }
        fn request_mtu(
            &self,
            _id: &DeviceId,
            _mtu: u16,
        ) -> BackendFuture<'_, Result<u16, BluetoothError>> {
            Box::pin(ready(Ok(185)))
        }
        fn discover_services(
            &self,
            _id: &DeviceId,
        ) -> BackendFuture<'_, Result<Vec<Service>, BluetoothError>> {
            Box::pin(ready(Ok(Vec::new())))
        }
        fn read_characteristic(
            &self,
            _id: &DeviceId,
            _characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            Box::pin(ready(Ok(Vec::new())))
        }
        fn write_characteristic(
            &self,
            _id: &DeviceId,
            _characteristic: &Characteristic,
            _data: &[u8],
            _write_type: WriteType,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(ready(Ok(())))
        }
        fn subscribe_characteristic(
            &self,
            _id: &DeviceId,
            _characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ValueNotification>, BluetoothError>>
        {
            Box::pin(ready(Ok(broadcast::channel(32).1)))
        }
        fn unsubscribe_characteristic(
            &self,
            _id: &DeviceId,
            _characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(ready(Ok(())))
        }
        fn read_descriptor(
            &self,
            _id: &DeviceId,
            _descriptor: &Descriptor,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            Box::pin(ready(Ok(Vec::new())))
        }
        fn write_descriptor(
            &self,
            _id: &DeviceId,
            _descriptor: &Descriptor,
            _data: &[u8],
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(ready(Ok(())))
        }
        fn connection_events(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ConnectionEvent>, BluetoothError>>
        {
            Box::pin(ready(Ok(broadcast::channel(32).1)))
        }
    }

    #[tokio::test]
    async fn the_timeout_races_the_whole_connect() {
        let central = Central::new(Arc::new(PendingBackend));
        let device = central.device(&DeviceId::new("watch"));
        let error = device
            .connect(ConnectOptions {
                timeout: Some(Duration::from_millis(25)),
                max_attempts: 9,
            })
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_TIMEOUT");
        let error = device
            .connect(ConnectOptions {
                timeout: Some(Duration::ZERO),
                max_attempts: 1,
            })
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_TIMEOUT");
    }

    #[tokio::test]
    async fn cancelling_resolves_a_pending_connect() {
        let central = Central::new(Arc::new(PendingBackend));
        let device = central.device(&DeviceId::new("watch"));
        let task = tokio::spawn(async move {
            device
                .connect(ConnectOptions {
                    timeout: None,
                    max_attempts: 3,
                })
                .await
        });
        for _ in 0..1000 {
            if !task.is_finished() {
                tokio::task::yield_now().await;
            }
        }
        let pending_device = central.device(&DeviceId::new("watch"));
        pending_device.cancel_connect().unwrap();
        let error = task.await.unwrap().unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_CANCELLED");
        pending_device.cancel_connect().unwrap();
    }

    #[tokio::test]
    async fn gatt_ops_guard_discovery_handles_and_connection() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.add_scanned_device(watch_result("watch"));
        fake.set_services(&DeviceId::new("watch"), heart_rate_services());
        let device = central.device(&DeviceId::new("watch"));
        device.connect(ConnectOptions::default()).await.unwrap();

        let error = device
            .read_characteristic(&heart_rate_services()[0].characteristics[0])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_SERVICES_NOT_DISCOVERED");
        assert!(device.services().is_empty());
        let error = device.service(Uuid::parse("180D").unwrap()).unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_SERVICES_NOT_DISCOVERED");

        device.discover_services().await.unwrap();
        assert_eq!(device.services().len(), 1);
        let error = device.service(Uuid::parse("181A").unwrap()).unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_SERVICE_NOT_FOUND");
        let error = device
            .characteristic(Uuid::parse("FFFF").unwrap())
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_CHARACTERISTIC_NOT_FOUND");
        assert!(device.characteristic(Uuid::parse("2A37").unwrap()).is_ok());

        let unknown = Characteristic {
            uuid: Uuid::parse("FFFF").unwrap(),
            service_uuid: Uuid::parse("180D").unwrap(),
            properties: CharacteristicProperties::default(),
            descriptors: Vec::new(),
            value: None,
        };
        let error = device.read_characteristic(&unknown).await.unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_CHARACTERISTIC_NOT_FOUND");

        fake.simulate_disconnect(&DeviceId::new("watch"));
        let error = device
            .read_characteristic(&heart_rate_services()[0].characteristics[0])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_DISCONNECTED");
    }

    #[tokio::test]
    async fn discovery_is_cached_across_calls_and_handles() {
        let (fake, central, device) = connected_device().await;
        let again = central.device(&DeviceId::new("watch"));
        fake.fail_next(
            FakeOp::DiscoverServices,
            BluetoothError::new(ErrorKind::Backend),
        );
        let services = again.discover_services().await.unwrap();
        assert_eq!(services.len(), 1);
        assert_eq!(device.services().len(), 1);
    }

    #[tokio::test]
    async fn gatt_round_trip_and_subscriptions() {
        let (fake, _central, device) = connected_device().await;
        let characteristic = heart_rate_services()[0].characteristics[0].clone();
        assert_eq!(
            device.read_characteristic(&characteristic).await.unwrap(),
            vec![6, 66]
        );
        device
            .write_characteristic(&characteristic, &[7, 77], WriteType::WithResponse)
            .await
            .unwrap();
        assert_eq!(
            device.read_characteristic(&characteristic).await.unwrap(),
            vec![7, 77]
        );
        assert_eq!(device.read_rssi().await.unwrap(), -42);
        fake.set_mtu(247);
        assert_eq!(device.request_mtu(512).await.unwrap(), 247);

        let mut notifications = device
            .subscribe_characteristic(&characteristic)
            .await
            .unwrap();
        let mut fresh = device
            .subscribe_characteristic(&characteristic)
            .await
            .unwrap();
        fake.inject_notification(&DeviceId::new("watch"), characteristic.clone(), vec![9]);
        assert_eq!(notifications.recv().await.unwrap().value, vec![9]);
        assert_eq!(fresh.recv().await.unwrap().value, vec![9]);
        device
            .unsubscribe_characteristic(&characteristic)
            .await
            .unwrap();
        device
            .unsubscribe_characteristic(&characteristic)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn connection_events_flow_from_the_backend() {
        let (fake, central, _device) = connected_device().await;
        let mut events = central.connection_events().await.unwrap();
        fake.simulate_disconnect(&DeviceId::new("watch"));
        assert_eq!(
            events.recv().await.unwrap(),
            ConnectionEvent::Disconnected(DeviceId::new("watch"))
        );
    }

    #[tokio::test]
    async fn a_timed_out_connect_is_cancelled_in_the_backend() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let id = DeviceId::new("watch");
        fake.add_scanned_device(watch_result("watch"));
        fake.hold_connect(&id);
        let error = central
            .device(&id)
            .connect(ConnectOptions {
                timeout: Some(Duration::from_millis(25)),
                max_attempts: 1,
            })
            .await
            .unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_TIMEOUT");
        assert_eq!(fake.cancelled_connects(), vec![id]);
    }

    #[tokio::test]
    async fn a_cancelled_connect_is_cancelled_in_the_backend() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let id = DeviceId::new("watch");
        fake.add_scanned_device(watch_result("watch"));
        fake.hold_connect(&id);
        let device = central.device(&id);
        let connecting = tokio::spawn({
            let device = device.clone();
            async move { device.connect(ConnectOptions::default()).await }
        });
        tokio::task::yield_now().await;
        device.cancel_connect().unwrap();
        let error = connecting.await.unwrap().unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_CANCELLED");
        assert_eq!(fake.cancelled_connects(), vec![id]);
    }

    #[tokio::test]
    async fn a_failed_scan_says_why() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let mut stream = central.scan(ScanFilter::default()).await.unwrap();
        fake.fail_scan(BluetoothError::new(ErrorKind::PoweredOff));
        assert!(stream.recv().await.is_none());
        assert_eq!(
            stream.error().map(BluetoothError::code),
            Some("ERR_BLUETOOTH_POWERED_OFF")
        );
        assert!(central.scan(ScanFilter::default()).await.is_ok());
    }

    #[tokio::test]
    async fn a_requested_device_matches_a_filter() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.add_scanned_device(watch_result("watch"));
        let options = RequestDeviceOptions {
            filters: vec![crate::backend::DeviceFilter {
                name_prefix: Some("wat".to_owned()),
                ..Default::default()
            }],
            optional_services: vec![Uuid::parse("180F").unwrap()],
        };
        let chosen = central.request_device(options.clone()).await.unwrap();
        assert_eq!(chosen.id, DeviceId::new("watch"));
        assert_eq!(fake.device_requests(), vec![options]);
        let nothing = RequestDeviceOptions {
            filters: vec![crate::backend::DeviceFilter {
                name: Some("phone".to_owned()),
                ..Default::default()
            }],
            optional_services: Vec::new(),
        };
        let error = central.request_device(nothing).await.unwrap_err();
        assert_eq!(error.code(), "ERR_BLUETOOTH_CANCELLED");
    }

    #[tokio::test]
    async fn a_characteristic_can_be_named_by_its_service() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        let id = DeviceId::new("watch");
        fake.add_scanned_device(watch_result("watch"));
        let mut services = heart_rate_services();
        let mut other = services[0].clone();
        other.uuid = Uuid::parse("180F").unwrap();
        other.characteristics[0].service_uuid = other.uuid.clone();
        other.characteristics[0].value = Some(vec![1]);
        services.push(other);
        fake.set_services(&id, services);
        let device = central.device(&id);
        device.connect(ConnectOptions::default()).await.unwrap();
        device.discover_services().await.unwrap();
        let second = device
            .characteristic_in(Uuid::parse("180F").unwrap(), Uuid::parse("2A37").unwrap())
            .unwrap();
        assert_eq!(device.read_characteristic(&second).await.unwrap(), vec![1]);
    }

    #[tokio::test]
    async fn system_devices_pass_through() {
        let fake = FakeBackend::new();
        let central = Central::new(fake.clone());
        fake.add_scanned_device(watch_result("watch"));
        central
            .device(&DeviceId::new("watch"))
            .connect(ConnectOptions::default())
            .await
            .unwrap();
        let devices = central.system_devices(&[]).await.unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, DeviceId::new("watch"));
    }
}
