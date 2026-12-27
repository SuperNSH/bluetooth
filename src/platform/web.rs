use std::sync::Arc;

use crate::backend::{CentralBackend, CharacteristicProperties, ServerBackend};
use crate::error::ErrorKind;

#[cfg_attr(not(target_family = "wasm"), cfg_attr(not(test), expect(dead_code)))]
fn web_error_name_to_kind(name: &str) -> ErrorKind {
    match name {
        "NotFoundError" => ErrorKind::DeviceNotFound,
        "SecurityError" => ErrorKind::Unauthorized,
        "InvalidStateError" => ErrorKind::DeviceNotConnected,
        _ => ErrorKind::Backend,
    }
}

#[cfg_attr(not(target_family = "wasm"), cfg_attr(not(test), expect(dead_code)))]
fn web_chooser_error_kind(name: &str) -> ErrorKind {
    match name {
        "NotFoundError" => ErrorKind::Cancelled,
        "SecurityError" => ErrorKind::Unauthorized,
        "TypeError" => ErrorKind::InvalidIdentifiers,
        _ => ErrorKind::Backend,
    }
}

#[cfg_attr(not(target_family = "wasm"), cfg_attr(not(test), expect(dead_code)))]
fn web_property_bit(name: &str) -> Option<u16> {
    match name {
        "broadcast" => Some(CharacteristicProperties::BROADCAST.bits()),
        "read" => Some(CharacteristicProperties::READ.bits()),
        "writeWithoutResponse" => Some(CharacteristicProperties::WRITE_NO_RESPONSE.bits()),
        "write" => Some(CharacteristicProperties::WRITE.bits()),
        "notify" => Some(CharacteristicProperties::NOTIFY.bits()),
        "indicate" => Some(CharacteristicProperties::INDICATE.bits()),
        "authenticatedSignedWrites" => {
            Some(CharacteristicProperties::AUTHENTICATED_SIGNED_WRITES.bits())
        }
        "reliableWrite" => Some(CharacteristicProperties::RELIABLE_WRITE.bits()),
        _ => None,
    }
}

pub fn central_backend() -> Option<Arc<dyn CentralBackend>> {
    #[cfg(not(target_family = "wasm"))]
    {
        None
    }
    #[cfg(target_family = "wasm")]
    {
        Some(native::central_backend())
    }
}

pub fn server_backend() -> Option<Arc<dyn ServerBackend>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_error_names_map_to_their_kinds() {
        assert_eq!(
            web_error_name_to_kind("NotFoundError"),
            ErrorKind::DeviceNotFound
        );
        assert_eq!(
            web_error_name_to_kind("SecurityError"),
            ErrorKind::Unauthorized
        );
        assert_eq!(
            web_error_name_to_kind("InvalidStateError"),
            ErrorKind::DeviceNotConnected
        );
        assert_eq!(web_error_name_to_kind("NetworkError"), ErrorKind::Backend);
        assert_eq!(web_error_name_to_kind(""), ErrorKind::Backend);
    }

    #[test]
    fn a_dismissed_chooser_is_a_cancel_not_a_missing_device() {
        assert_eq!(
            web_chooser_error_kind("NotFoundError"),
            ErrorKind::Cancelled
        );
        assert_eq!(
            web_chooser_error_kind("SecurityError"),
            ErrorKind::Unauthorized
        );
        assert_eq!(
            web_chooser_error_kind("TypeError"),
            ErrorKind::InvalidIdentifiers
        );
        assert_eq!(web_chooser_error_kind("NetworkError"), ErrorKind::Backend);
    }

    #[test]
    fn web_property_flags_map_to_spec_bits() {
        let bit = |flag: &str| web_property_bit(flag).map(CharacteristicProperties::from_bits);
        assert_eq!(bit("broadcast"), Some(CharacteristicProperties::BROADCAST));
        assert_eq!(bit("read"), Some(CharacteristicProperties::READ));
        assert_eq!(
            bit("writeWithoutResponse"),
            Some(CharacteristicProperties::WRITE_NO_RESPONSE)
        );
        assert_eq!(bit("write"), Some(CharacteristicProperties::WRITE));
        assert_eq!(bit("notify"), Some(CharacteristicProperties::NOTIFY));
        assert_eq!(bit("indicate"), Some(CharacteristicProperties::INDICATE));
        assert_eq!(
            bit("authenticatedSignedWrites"),
            Some(CharacteristicProperties::AUTHENTICATED_SIGNED_WRITES)
        );
        assert_eq!(
            bit("reliableWrite"),
            Some(CharacteristicProperties::RELIABLE_WRITE)
        );
        assert_eq!(web_property_bit("writableAuxiliary"), None);
        assert_eq!(web_property_bit(""), None);
    }
}

#[cfg(target_family = "wasm")]
mod native {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::future::{Future, ready};
    use std::pin::Pin;
    use std::rc::Rc;
    use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use tokio::sync::broadcast;
    use wasm_bindgen::{JsCast, closure::Closure, prelude::*};

    use crate::backend::{
        AdapterState, BackendFuture, CentralBackend, Characteristic, CharacteristicProperties,
        ConnectionEvent, Descriptor, DeviceId, DeviceInfo, RequestDeviceOptions, ScanFilter,
        ScanResult, Service, Uuid, ValueNotification, WriteType,
    };
    use crate::clock;
    use crate::error::{BluetoothError, ErrorKind};

    use super::{web_chooser_error_kind, web_error_name_to_kind, web_property_bit};

    const WEB_TIMEOUT: Duration = Duration::from_secs(30);

    #[wasm_bindgen]
    extern "C" {
        type Bluetooth;

        #[wasm_bindgen(method, catch, js_name = "getAvailability")]
        fn get_availability(this: &Bluetooth) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "requestDevice")]
        fn request_device(
            this: &Bluetooth,
            options: &ChooserOptions,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "addEventListener")]
        fn add_availability_listener(
            this: &Bluetooth,
            type_: &str,
            listener: &js_sys::Function,
        ) -> Result<(), JsValue>;

        type ChooserOptions;

        #[wasm_bindgen(method, setter)]
        fn set_filters(this: &ChooserOptions, filters: &js_sys::Array);

        #[wasm_bindgen(method, setter, js_name = "optionalServices")]
        fn set_optional_services(this: &ChooserOptions, services: &js_sys::Array);

        #[wasm_bindgen(method, setter, js_name = "acceptAllDevices")]
        fn set_accept_all_devices(this: &ChooserOptions, accept: bool);

        #[derive(Clone)]
        type BluetoothDevice;

        #[wasm_bindgen(method, getter)]
        fn gatt(this: &BluetoothDevice) -> BluetoothRemoteGATTServer;

        #[wasm_bindgen(method, getter)]
        fn id(this: &BluetoothDevice) -> String;

        #[wasm_bindgen(method, getter)]
        fn name(this: &BluetoothDevice) -> Option<String>;

        #[wasm_bindgen(method, catch, js_name = "addEventListener")]
        fn add_event_listener(
            this: &BluetoothDevice,
            type_: &str,
            listener: &js_sys::Function,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(method, catch, js_name = "removeEventListener")]
        fn remove_event_listener(
            this: &BluetoothDevice,
            type_: &str,
            listener: &js_sys::Function,
        ) -> Result<(), JsValue>;

        type BluetoothRemoteGATTServer;

        #[wasm_bindgen(method, getter)]
        fn connected(this: &BluetoothRemoteGATTServer) -> bool;

        #[wasm_bindgen(method, catch)]
        fn connect(this: &BluetoothRemoteGATTServer) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method)]
        fn disconnect(this: &BluetoothRemoteGATTServer);

        #[wasm_bindgen(method, catch, js_name = "getPrimaryServices")]
        fn get_primary_services(
            this: &BluetoothRemoteGATTServer,
        ) -> Result<js_sys::Promise, JsValue>;

        #[derive(Clone)]
        type BluetoothRemoteGATTService;

        #[wasm_bindgen(method, getter, js_name = "uuid")]
        fn service_uuid(this: &BluetoothRemoteGATTService) -> String;

        #[wasm_bindgen(method, getter, js_name = "isPrimary")]
        fn is_primary(this: &BluetoothRemoteGATTService) -> bool;

        #[wasm_bindgen(method, catch, js_name = "getIncludedServices")]
        fn get_included_services(
            this: &BluetoothRemoteGATTService,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "getCharacteristics")]
        fn get_characteristics(
            this: &BluetoothRemoteGATTService,
        ) -> Result<js_sys::Promise, JsValue>;

        #[derive(Clone)]
        type BluetoothRemoteGATTCharacteristic;

        #[wasm_bindgen(method, getter, js_name = "uuid")]
        fn characteristic_uuid(this: &BluetoothRemoteGATTCharacteristic) -> String;

        #[wasm_bindgen(method, getter)]
        fn properties(this: &BluetoothRemoteGATTCharacteristic) -> JsValue;

        #[wasm_bindgen(method, getter)]
        fn value(this: &BluetoothRemoteGATTCharacteristic) -> JsValue;

        #[wasm_bindgen(method, catch, js_name = "readValue")]
        fn read_value(this: &BluetoothRemoteGATTCharacteristic)
        -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "writeValueWithResponse")]
        fn write_value_with_response(
            this: &BluetoothRemoteGATTCharacteristic,
            value: &js_sys::Object,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "writeValueWithoutResponse")]
        fn write_value_without_response(
            this: &BluetoothRemoteGATTCharacteristic,
            value: &js_sys::Object,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "getDescriptors")]
        fn get_descriptors(
            this: &BluetoothRemoteGATTCharacteristic,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "startNotifications")]
        fn start_notifications(
            this: &BluetoothRemoteGATTCharacteristic,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "stopNotifications")]
        fn stop_notifications(
            this: &BluetoothRemoteGATTCharacteristic,
        ) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "addEventListener")]
        fn add_value_listener(
            this: &BluetoothRemoteGATTCharacteristic,
            type_: &str,
            listener: &js_sys::Function,
        ) -> Result<(), JsValue>;

        #[wasm_bindgen(method, catch, js_name = "removeEventListener")]
        fn remove_value_listener(
            this: &BluetoothRemoteGATTCharacteristic,
            type_: &str,
            listener: &js_sys::Function,
        ) -> Result<(), JsValue>;

        #[derive(Clone)]
        type BluetoothRemoteGATTDescriptor;

        #[wasm_bindgen(method, getter)]
        fn uuid(this: &BluetoothRemoteGATTDescriptor) -> String;

        #[wasm_bindgen(method, catch, js_name = "readValue")]
        fn read(this: &BluetoothRemoteGATTDescriptor) -> Result<js_sys::Promise, JsValue>;

        #[wasm_bindgen(method, catch, js_name = "writeValue")]
        fn write(
            this: &BluetoothRemoteGATTDescriptor,
            value: &js_sys::Object,
        ) -> Result<js_sys::Promise, JsValue>;

        type QuietPromise;

        #[wasm_bindgen(method, catch, js_name = "catch")]
        fn quiet_catch(this: &QuietPromise, on_reject: &js_sys::Function) -> Result<(), JsValue>;
    }

    static QUIET_HANDLER: LazyLock<JsMutex<Option<js_sys::Function>>> =
        LazyLock::new(|| JsMutex::new(None));

    fn quiet_handler() -> js_sys::Function {
        let mut handler = QUIET_HANDLER.lock();
        handler
            .get_or_insert_with(|| {
                let noop: Closure<dyn FnMut(JsValue)> = Closure::own_aborting(|_| ());
                js_sys::Function::from(noop.into_js_value())
            })
            .clone()
    }

    struct JsMutex<T>(Mutex<T>);

    // SAFETY: wasm32 runs all Rust and JS on one thread; the guarded data cannot race.
    unsafe impl<T> Send for JsMutex<T> {}

    // SAFETY: the same single thread; JS callbacks run between polls, never during one.
    unsafe impl<T> Sync for JsMutex<T> {}

    impl<T> JsMutex<T> {
        fn new(value: T) -> Self {
            Self(Mutex::new(value))
        }

        fn lock(&self) -> MutexGuard<'_, T> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    struct PromiseSlot {
        outcome: Option<Result<JsValue, JsValue>>,
        waker: Option<Waker>,
    }

    struct PromiseFuture {
        slot: Rc<RefCell<PromiseSlot>>,
        _on_fulfilled: Closure<dyn FnMut(JsValue)>,
        _on_rejected: Closure<dyn FnMut(JsValue)>,
    }

    fn promise_future(promise: &js_sys::Promise) -> PromiseFuture {
        let slot = Rc::new(RefCell::new(PromiseSlot {
            outcome: None,
            waker: None,
        }));
        let fulfilled = Rc::clone(&slot);
        let on_fulfilled: Closure<dyn FnMut(JsValue)> =
            Closure::own_aborting(move |value: JsValue| {
                finish_slot(&fulfilled, Ok(value));
            });
        let rejected = Rc::clone(&slot);
        let on_rejected: Closure<dyn FnMut(JsValue)> =
            Closure::own_aborting(move |error: JsValue| {
                finish_slot(&rejected, Err(error));
            });
        let derived = promise.then2(&on_fulfilled, &on_rejected);
        let quiet: QuietPromise = derived.unchecked_into();
        let _ = quiet.quiet_catch(&quiet_handler());
        PromiseFuture {
            slot,
            _on_fulfilled: on_fulfilled,
            _on_rejected: on_rejected,
        }
    }

    fn finish_slot(slot: &Rc<RefCell<PromiseSlot>>, outcome: Result<JsValue, JsValue>) {
        let waker = {
            let mut slot = slot.borrow_mut();
            slot.outcome = Some(outcome);
            slot.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    impl Future for PromiseFuture {
        type Output = Result<JsValue, JsValue>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut slot = self.slot.borrow_mut();
            match slot.outcome.take() {
                Some(outcome) => Poll::Ready(outcome),
                None => {
                    slot.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }
    }

    struct OnMain<F>(Pin<Box<F>>);

    // SAFETY: wasm32 runs all Rust and JS on one thread; this future never crosses to another.
    unsafe impl<F> Send for OnMain<F> {}

    impl<F: Future> Future for OnMain<F> {
        type Output = F::Output;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            self.get_mut().0.as_mut().poll(cx)
        }
    }

    fn on_main<F: Future>(block: F) -> OnMain<F> {
        OnMain(Box::pin(block))
    }

    fn js_get(target: &JsValue, name: &str) -> Option<JsValue> {
        if !target.is_object() {
            return None;
        }
        js_sys::Reflect::get(
            &js_sys::Object::from(target.clone()),
            &JsValue::from_str(name),
        )
        .ok()
    }

    fn web_bluetooth() -> Option<Bluetooth> {
        let navigator = js_get(&js_sys::global(), "navigator")?;
        let bluetooth = js_get(&navigator, "bluetooth")?;
        if bluetooth.is_undefined() || bluetooth.is_null() {
            return None;
        }
        Some(bluetooth.unchecked_into::<Bluetooth>())
    }

    fn error_name(error: &JsValue) -> String {
        js_get(error, "name")
            .and_then(|name| name.as_string())
            .unwrap_or_default()
    }

    fn web_error_or(error: JsValue, fallback: ErrorKind) -> BluetoothError {
        match web_error_name_to_kind(&error_name(&error)) {
            ErrorKind::Backend => BluetoothError::new(fallback),
            kind => BluetoothError::new(kind),
        }
    }

    fn js_throw(error: JsValue) -> BluetoothError {
        web_error_or(error, ErrorKind::Backend)
    }

    async fn bounded(
        promise: &js_sys::Promise,
    ) -> Result<Result<JsValue, JsValue>, BluetoothError> {
        tokio::select! {
            biased;
            outcome = promise_future(promise) => Ok(outcome),
            () = clock::sleep(WEB_TIMEOUT) => Err(BluetoothError::new(ErrorKind::Timeout)),
        }
    }

    async fn settle(
        promise: js_sys::Promise,
        fallback: ErrorKind,
    ) -> Result<JsValue, BluetoothError> {
        bounded(&promise)
            .await?
            .map_err(|error| web_error_or(error, fallback))
    }

    async fn attributes(
        call: Result<js_sys::Promise, JsValue>,
    ) -> Result<js_sys::Array, BluetoothError> {
        let promise = call.map_err(js_throw)?;
        match bounded(&promise).await? {
            Ok(list) => Ok(js_sys::Array::from(&list)),
            Err(error)
                if matches!(
                    error_name(&error).as_str(),
                    "NotFoundError" | "NotSupportedError"
                ) =>
            {
                Ok(js_sys::Array::new())
            }
            Err(error) => Err(web_error_or(error, ErrorKind::ServicesDiscoveryFailed)),
        }
    }

    async fn included_services(
        service: &BluetoothRemoteGATTService,
    ) -> Result<Vec<Uuid>, BluetoothError> {
        let Ok(call) = service.get_included_services() else {
            return Ok(Vec::new());
        };
        attributes(Ok(call))
            .await?
            .iter()
            .map(|included| {
                parse_uuid(
                    included
                        .unchecked_into::<BluetoothRemoteGATTService>()
                        .service_uuid(),
                )
            })
            .collect()
    }

    fn uuid_array(uuids: &[Uuid]) -> js_sys::Array {
        let array = js_sys::Array::new();
        for uuid in uuids {
            array.push(&JsValue::from_str(uuid.as_str()));
        }
        array
    }

    fn set_property(
        target: &js_sys::Object,
        name: &str,
        value: &JsValue,
    ) -> Result<(), BluetoothError> {
        js_sys::Reflect::set(target, &JsValue::from_str(name), value)
            .map(|_| ())
            .map_err(js_throw)
    }

    fn chooser_options(options: &RequestDeviceOptions) -> Result<ChooserOptions, BluetoothError> {
        let chooser: ChooserOptions = js_sys::Object::new().unchecked_into();
        if options.filters.is_empty() {
            chooser.set_accept_all_devices(true);
        } else {
            let filters = js_sys::Array::new();
            for filter in &options.filters {
                let entry = js_sys::Object::new();
                if !filter.service_uuids.is_empty() {
                    set_property(&entry, "services", &uuid_array(&filter.service_uuids))?;
                }
                if let Some(name) = &filter.name {
                    set_property(&entry, "name", &JsValue::from_str(name))?;
                }
                if let Some(prefix) = &filter.name_prefix {
                    set_property(&entry, "namePrefix", &JsValue::from_str(prefix))?;
                }
                filters.push(&entry);
            }
            chooser.set_filters(&filters);
        }
        chooser.set_optional_services(&uuid_array(&options.optional_services));
        Ok(chooser)
    }

    fn chooser_error(error: JsValue) -> BluetoothError {
        BluetoothError::new(web_chooser_error_kind(&error_name(&error)))
    }

    const WEB_PROPERTY_FLAGS: [&str; 8] = [
        "broadcast",
        "read",
        "writeWithoutResponse",
        "write",
        "notify",
        "indicate",
        "authenticatedSignedWrites",
        "reliableWrite",
    ];

    fn web_properties(properties: &JsValue) -> CharacteristicProperties {
        let bag = js_sys::Object::from(properties.clone());
        let mut bits = 0;
        for flag in WEB_PROPERTY_FLAGS {
            let set = js_get(&bag, flag)
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            if set {
                bits |= web_property_bit(flag).unwrap_or(0);
            }
        }
        CharacteristicProperties::from_bits(bits)
    }

    fn value_bytes(value: &JsValue, malformed: ErrorKind) -> Result<Vec<u8>, BluetoothError> {
        if !value.is_instance_of::<js_sys::DataView>() {
            return Err(BluetoothError::new(malformed));
        }
        let view = js_sys::DataView::from(value.clone());
        let buffer = view.buffer();
        let bytes = js_sys::Uint8Array::new_with_byte_offset_and_length(
            &buffer,
            view.byte_offset() as u32,
            view.byte_length() as u32,
        );
        Ok(bytes.to_vec())
    }

    fn js_value_of(data: &[u8]) -> js_sys::Object {
        js_sys::Object::from(js_sys::Uint8Array::from(data))
    }

    fn parse_uuid(value: String) -> Result<Uuid, BluetoothError> {
        Uuid::parse(&value).map_err(|_| BluetoothError::new(ErrorKind::ServicesDiscoveryFailed))
    }

    struct WebDevice {
        device: BluetoothDevice,
        disconnected: Closure<dyn FnMut(JsValue)>,
    }

    struct Subscription {
        characteristic: BluetoothRemoteGATTCharacteristic,
        values: Closure<dyn FnMut(JsValue)>,
        sender: broadcast::Sender<ValueNotification>,
    }

    #[derive(Default)]
    struct GattHandles {
        services: HashMap<(DeviceId, Uuid), BluetoothRemoteGATTService>,
        characteristics: HashMap<(DeviceId, Uuid, Uuid), BluetoothRemoteGATTCharacteristic>,
        descriptors: HashMap<(DeviceId, Uuid, Uuid, Uuid), BluetoothRemoteGATTDescriptor>,
    }

    pub struct WebCentral {
        events: broadcast::Sender<ConnectionEvent>,
        states: broadcast::Sender<AdapterState>,
        availability: JsMutex<Option<Closure<dyn FnMut(JsValue)>>>,
        devices: JsMutex<HashMap<DeviceId, WebDevice>>,
        handles: JsMutex<GattHandles>,
        subscriptions: JsMutex<HashMap<(DeviceId, Uuid, Uuid), Subscription>>,
    }

    static CENTRAL: LazyLock<Arc<WebCentral>> = LazyLock::new(|| {
        let (events, _) = broadcast::channel(32);
        Arc::new(WebCentral {
            events,
            states: broadcast::channel(32).0,
            availability: JsMutex::new(None),
            devices: JsMutex::new(HashMap::new()),
            handles: JsMutex::new(GattHandles::default()),
            subscriptions: JsMutex::new(HashMap::new()),
        })
    });

    pub fn central_backend() -> Arc<dyn CentralBackend> {
        (*CENTRAL).clone()
    }

    impl WebCentral {
        fn device(&self, id: &DeviceId) -> Result<BluetoothDevice, BluetoothError> {
            self.devices
                .lock()
                .get(id)
                .map(|entry| entry.device.clone())
                .ok_or_else(|| BluetoothError::new(ErrorKind::DeviceNotFound))
        }

        fn characteristic_handle(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> Result<BluetoothRemoteGATTCharacteristic, BluetoothError> {
            self.handles
                .lock()
                .characteristics
                .get(&(
                    id.clone(),
                    characteristic.service_uuid.clone(),
                    characteristic.uuid.clone(),
                ))
                .cloned()
                .ok_or_else(|| BluetoothError::new(ErrorKind::CharacteristicNotFound))
        }

        fn descriptor_handle(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
        ) -> Result<BluetoothRemoteGATTDescriptor, BluetoothError> {
            self.handles
                .lock()
                .descriptors
                .get(&(
                    id.clone(),
                    descriptor.service_uuid.clone(),
                    descriptor.characteristic_uuid.clone(),
                    descriptor.uuid.clone(),
                ))
                .cloned()
                .ok_or_else(|| BluetoothError::new(ErrorKind::DescriptorNotFound))
        }

        fn drop_handles(&self, id: &DeviceId) {
            let mut handles = self.handles.lock();
            handles.services.retain(|key, _| key.0 != *id);
            handles.characteristics.retain(|key, _| key.0 != *id);
            handles.descriptors.retain(|key, _| key.0 != *id);
        }

        fn forget(&self, id: &DeviceId) {
            self.drop_handles(id);
            let stale: Vec<Subscription> = {
                let mut subscriptions = self.subscriptions.lock();
                let keys: Vec<_> = subscriptions
                    .keys()
                    .filter(|key| key.0 == *id)
                    .cloned()
                    .collect();
                keys.iter()
                    .filter_map(|key| subscriptions.remove(key))
                    .collect()
            };
            for subscription in stale {
                let listener = js_sys::Function::from(subscription.values.as_js_value().clone());
                let _ = subscription
                    .characteristic
                    .remove_value_listener("characteristicvaluechanged", &listener);
            }
        }

        fn watch_availability(&self) -> Result<(), BluetoothError> {
            let Some(bluetooth) = web_bluetooth() else {
                return Ok(());
            };
            let mut slot = self.availability.lock();
            if slot.is_some() {
                return Ok(());
            }
            let states = self.states.clone();
            let changed: Closure<dyn FnMut(JsValue)> =
                Closure::own_aborting(move |event: JsValue| {
                    let available = js_get(&event, "value").and_then(|value| value.as_bool());
                    let _ = states.send(if available == Some(true) {
                        AdapterState::On
                    } else {
                        AdapterState::Unsupported
                    });
                });
            let listener = js_sys::Function::from(changed.as_js_value().clone());
            bluetooth
                .add_availability_listener("availabilitychanged", &listener)
                .map_err(js_throw)?;
            *slot = Some(changed);
            Ok(())
        }

        async fn choose_device(
            &self,
            options: RequestDeviceOptions,
        ) -> Result<DeviceInfo, BluetoothError> {
            let bluetooth =
                web_bluetooth().ok_or_else(|| BluetoothError::new(ErrorKind::Unsupported))?;
            let chooser = chooser_options(&options)?;
            let promise = bluetooth.request_device(&chooser).map_err(chooser_error)?;
            let picked = promise_future(&promise).await.map_err(chooser_error)?;
            let device: BluetoothDevice = picked.unchecked_into();
            let id = DeviceId::new(device.id());
            let info = DeviceInfo {
                id: id.clone(),
                name: device.name(),
            };
            let lost = id.clone();
            let disconnected: Closure<dyn FnMut(JsValue)> =
                Closure::own_aborting(move |_: JsValue| {
                    CENTRAL.forget(&lost);
                    let _ = CENTRAL
                        .events
                        .send(ConnectionEvent::Disconnected(lost.clone()));
                });
            let listener = js_sys::Function::from(disconnected.as_js_value().clone());
            device
                .add_event_listener("gattserverdisconnected", &listener)
                .map_err(js_throw)?;
            let retired = self.devices.lock().insert(
                id,
                WebDevice {
                    device,
                    disconnected,
                },
            );
            if let Some(retired) = retired {
                let old = js_sys::Function::from(retired.disconnected.as_js_value().clone());
                let _ = retired
                    .device
                    .remove_event_listener("gattserverdisconnected", &old);
            }
            Ok(info)
        }

        async fn connect_inner(&self, id: &DeviceId) -> Result<(), BluetoothError> {
            let device = self.device(id)?;
            let gatt = device.gatt();
            if gatt.connected() {
                return Err(BluetoothError::new(ErrorKind::AlreadyConnected));
            }
            let promise = gatt.connect().map_err(js_throw)?;
            if let Err(error) = settle(promise, ErrorKind::ConnectFailed).await {
                gatt.disconnect();
                return Err(error);
            }
            let _ = self.events.send(ConnectionEvent::Connected(id.clone()));
            Ok(())
        }

        fn disconnect_inner(&self, id: &DeviceId) {
            let device = self
                .devices
                .lock()
                .get(id)
                .map(|entry| entry.device.clone());
            if let Some(device) = device {
                device.gatt().disconnect();
            }
        }

        fn connected_now(&self, id: &DeviceId) -> bool {
            self.devices
                .lock()
                .get(id)
                .is_some_and(|entry| entry.device.gatt().connected())
        }

        async fn discover_inner(&self, id: &DeviceId) -> Result<Vec<Service>, BluetoothError> {
            let device = self.device(id)?;
            let gatt = device.gatt();
            if !gatt.connected() {
                return Err(BluetoothError::new(ErrorKind::DeviceNotConnected));
            }
            self.drop_handles(id);
            let services_array = attributes(gatt.get_primary_services()).await?;
            let mut services = Vec::with_capacity(services_array.length() as usize);
            for index in 0..services_array.length() {
                let service: BluetoothRemoteGATTService =
                    services_array.get(index).unchecked_into();
                let service_uuid = parse_uuid(service.service_uuid())?;
                let characteristics_array = attributes(service.get_characteristics()).await?;
                let mut characteristics =
                    Vec::with_capacity(characteristics_array.length() as usize);
                for index in 0..characteristics_array.length() {
                    let characteristic: BluetoothRemoteGATTCharacteristic =
                        characteristics_array.get(index).unchecked_into();
                    characteristics.push(
                        self.characteristic_of(id, &service_uuid, characteristic)
                            .await?,
                    );
                }
                let included_services = included_services(&service).await?;
                self.handles
                    .lock()
                    .services
                    .insert((id.clone(), service_uuid.clone()), service.clone());
                services.push(Service {
                    uuid: service_uuid,
                    primary: service.is_primary(),
                    characteristics,
                    included_services,
                });
            }
            Ok(services)
        }

        async fn characteristic_of(
            &self,
            id: &DeviceId,
            service_uuid: &Uuid,
            characteristic: BluetoothRemoteGATTCharacteristic,
        ) -> Result<Characteristic, BluetoothError> {
            let characteristic_uuid = parse_uuid(characteristic.characteristic_uuid())?;
            let descriptors_array = attributes(characteristic.get_descriptors()).await?;
            let mut descriptors = Vec::with_capacity(descriptors_array.length() as usize);
            for index in 0..descriptors_array.length() {
                let descriptor: BluetoothRemoteGATTDescriptor =
                    descriptors_array.get(index).unchecked_into();
                let descriptor_uuid = parse_uuid(descriptor.uuid())?;
                self.handles.lock().descriptors.insert(
                    (
                        id.clone(),
                        service_uuid.clone(),
                        characteristic_uuid.clone(),
                        descriptor_uuid.clone(),
                    ),
                    descriptor,
                );
                descriptors.push(Descriptor {
                    uuid: descriptor_uuid,
                    characteristic_uuid: characteristic_uuid.clone(),
                    service_uuid: service_uuid.clone(),
                    value: None,
                });
            }
            let current = characteristic.value();
            let value = (!current.is_null() && !current.is_undefined())
                .then(|| value_bytes(&current, ErrorKind::CharacteristicInvalidDataFormat))
                .transpose()?;
            let properties = web_properties(&characteristic.properties());
            self.handles.lock().characteristics.insert(
                (
                    id.clone(),
                    service_uuid.clone(),
                    characteristic_uuid.clone(),
                ),
                characteristic,
            );
            Ok(Characteristic {
                uuid: characteristic_uuid,
                service_uuid: service_uuid.clone(),
                properties,
                descriptors,
                value,
            })
        }

        async fn read_characteristic_inner(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> Result<Vec<u8>, BluetoothError> {
            let handle = self.characteristic_handle(id, characteristic)?;
            let value = settle(
                handle.read_value().map_err(js_throw)?,
                ErrorKind::CharacteristicReadFailed,
            )
            .await?;
            value_bytes(&value, ErrorKind::CharacteristicInvalidDataFormat)
        }

        async fn write_characteristic_inner(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
            data: &[u8],
            write_type: WriteType,
        ) -> Result<(), BluetoothError> {
            let handle = self.characteristic_handle(id, characteristic)?;
            let value = js_value_of(data);
            let promise = match write_type {
                WriteType::WithResponse => handle.write_value_with_response(&value),
                WriteType::WithoutResponse => handle.write_value_without_response(&value),
            }
            .map_err(js_throw)?;
            settle(promise, ErrorKind::CharacteristicWriteFailed).await?;
            Ok(())
        }

        async fn subscribe_characteristic_inner(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> Result<broadcast::Receiver<ValueNotification>, BluetoothError> {
            let key = (
                id.clone(),
                characteristic.service_uuid.clone(),
                characteristic.uuid.clone(),
            );
            if let Some(subscription) = self.subscriptions.lock().get(&key) {
                return Ok(subscription.sender.subscribe());
            }
            let handle = self.characteristic_handle(id, characteristic)?;
            let sender = broadcast::channel(32).0;
            let receiver = sender.subscribe();
            let notified = characteristic.clone();
            let events = sender.clone();
            let values: Closure<dyn FnMut(JsValue)> =
                Closure::own_aborting(move |event: JsValue| {
                    let value =
                        js_get(&event, "target").and_then(|target| js_get(&target, "value"));
                    let value = value.and_then(|value| {
                        value_bytes(&value, ErrorKind::CharacteristicInvalidDataFormat).ok()
                    });
                    if let Some(bytes) = value {
                        let _ = events.send(ValueNotification {
                            characteristic: notified.clone(),
                            value: bytes,
                        });
                    }
                });
            let listener = js_sys::Function::from(values.as_js_value().clone());
            handle
                .add_value_listener("characteristicvaluechanged", &listener)
                .map_err(js_throw)?;
            let started = match handle.start_notifications() {
                Ok(promise) => settle(promise, ErrorKind::CharacteristicNotifyChangeFailed).await,
                Err(error) => Err(js_throw(error)),
            };
            if let Err(error) = started {
                let _ = handle.remove_value_listener("characteristicvaluechanged", &listener);
                return Err(error);
            }
            let winner = {
                let mut subscriptions = self.subscriptions.lock();
                match subscriptions.get(&key) {
                    Some(existing) => Some(existing.sender.subscribe()),
                    None => {
                        subscriptions.insert(
                            key,
                            Subscription {
                                characteristic: handle.clone(),
                                values,
                                sender,
                            },
                        );
                        None
                    }
                }
            };
            if let Some(winner) = winner {
                let _ = handle.remove_value_listener("characteristicvaluechanged", &listener);
                return Ok(winner);
            }
            Ok(receiver)
        }

        async fn unsubscribe_characteristic_inner(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> Result<(), BluetoothError> {
            let key = (
                id.clone(),
                characteristic.service_uuid.clone(),
                characteristic.uuid.clone(),
            );
            let Some(subscription) = self.subscriptions.lock().remove(&key) else {
                return Ok(());
            };
            let listener = js_sys::Function::from(subscription.values.as_js_value().clone());
            let _ = subscription
                .characteristic
                .remove_value_listener("characteristicvaluechanged", &listener);
            let outcome = settle(
                subscription
                    .characteristic
                    .stop_notifications()
                    .map_err(js_throw)?,
                ErrorKind::CharacteristicNotifyChangeFailed,
            )
            .await;
            outcome.map(|_| ())
        }

        async fn read_descriptor_inner(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
        ) -> Result<Vec<u8>, BluetoothError> {
            let handle = self.descriptor_handle(id, descriptor)?;
            let value = settle(
                handle.read().map_err(js_throw)?,
                ErrorKind::DescriptorReadFailed,
            )
            .await?;
            value_bytes(&value, ErrorKind::DescriptorReadFailed)
        }

        async fn write_descriptor_inner(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
            data: &[u8],
        ) -> Result<(), BluetoothError> {
            let handle = self.descriptor_handle(id, descriptor)?;
            let value = js_value_of(data);
            settle(
                handle.write(&value).map_err(js_throw)?,
                ErrorKind::DescriptorWriteFailed,
            )
            .await?;
            Ok(())
        }
    }

    impl CentralBackend for WebCentral {
        fn adapter_state(&self) -> BackendFuture<'_, Result<AdapterState, BluetoothError>> {
            Box::pin(on_main(async move {
                let Some(bluetooth) = web_bluetooth() else {
                    return Ok(AdapterState::Unsupported);
                };
                let promise = bluetooth.get_availability().map_err(js_throw)?;
                let available = settle(promise, ErrorKind::Backend).await?;
                Ok(if available.as_bool() == Some(true) {
                    AdapterState::On
                } else {
                    AdapterState::Unsupported
                })
            }))
        }

        fn state_changes(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<AdapterState>, BluetoothError>> {
            Box::pin(on_main(async move {
                let receiver = self.states.subscribe();
                self.watch_availability()?;
                Ok(receiver)
            }))
        }

        fn start_scan(
            &self,
            _filter: ScanFilter,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ScanResult>, BluetoothError>> {
            Box::pin(ready(Err(BluetoothError::new(ErrorKind::Unsupported))))
        }

        fn stop_scan(&self) -> BackendFuture<'_, Result<(), BluetoothError>> {
            Box::pin(ready(Ok(())))
        }

        fn request_device(
            &self,
            options: RequestDeviceOptions,
        ) -> BackendFuture<'_, Result<DeviceInfo, BluetoothError>> {
            Box::pin(on_main(async move { self.choose_device(options).await }))
        }

        fn system_devices(
            &self,
            service_uuids: &[Uuid],
        ) -> BackendFuture<'_, Result<Vec<DeviceInfo>, BluetoothError>> {
            let wanted = service_uuids.to_vec();
            Box::pin(on_main(async move {
                let devices = self.devices.lock();
                let handles = self.handles.lock();
                Ok(devices
                    .iter()
                    .filter(|(id, entry)| {
                        entry.device.gatt().connected()
                            && (wanted.is_empty()
                                || wanted.iter().any(|uuid| {
                                    handles
                                        .services
                                        .contains_key(&((*id).clone(), uuid.clone()))
                                }))
                    })
                    .map(|(id, entry)| DeviceInfo {
                        id: id.clone(),
                        name: entry.device.name(),
                    })
                    .collect())
            }))
        }

        fn connect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            Box::pin(on_main(async move { self.connect_inner(&id).await }))
        }

        fn disconnect(&self, id: &DeviceId) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            Box::pin(on_main(async move {
                self.disconnect_inner(&id);
                Ok(())
            }))
        }

        fn is_connected(&self, id: &DeviceId) -> BackendFuture<'_, Result<bool, BluetoothError>> {
            let id = id.clone();
            Box::pin(on_main(async move { Ok(self.connected_now(&id)) }))
        }

        fn read_rssi(&self, _id: &DeviceId) -> BackendFuture<'_, Result<i8, BluetoothError>> {
            Box::pin(ready(Err(BluetoothError::new(ErrorKind::Unsupported))))
        }

        fn request_mtu(
            &self,
            _id: &DeviceId,
            _mtu: u16,
        ) -> BackendFuture<'_, Result<u16, BluetoothError>> {
            Box::pin(ready(Err(BluetoothError::new(ErrorKind::Unsupported))))
        }

        fn discover_services(
            &self,
            id: &DeviceId,
        ) -> BackendFuture<'_, Result<Vec<Service>, BluetoothError>> {
            let id = id.clone();
            Box::pin(on_main(async move { self.discover_inner(&id).await }))
        }

        fn read_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            let id = id.clone();
            let characteristic = characteristic.clone();
            Box::pin(on_main(async move {
                self.read_characteristic_inner(&id, &characteristic).await
            }))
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
            Box::pin(on_main(async move {
                self.write_characteristic_inner(&id, &characteristic, &data, write_type)
                    .await
            }))
        }

        fn subscribe_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ValueNotification>, BluetoothError>>
        {
            let id = id.clone();
            let characteristic = characteristic.clone();
            Box::pin(on_main(async move {
                self.subscribe_characteristic_inner(&id, &characteristic)
                    .await
            }))
        }

        fn unsubscribe_characteristic(
            &self,
            id: &DeviceId,
            characteristic: &Characteristic,
        ) -> BackendFuture<'_, Result<(), BluetoothError>> {
            let id = id.clone();
            let characteristic = characteristic.clone();
            Box::pin(on_main(async move {
                self.unsubscribe_characteristic_inner(&id, &characteristic)
                    .await
            }))
        }

        fn read_descriptor(
            &self,
            id: &DeviceId,
            descriptor: &Descriptor,
        ) -> BackendFuture<'_, Result<Vec<u8>, BluetoothError>> {
            let id = id.clone();
            let descriptor = descriptor.clone();
            Box::pin(on_main(async move {
                self.read_descriptor_inner(&id, &descriptor).await
            }))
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
            Box::pin(on_main(async move {
                self.write_descriptor_inner(&id, &descriptor, &data).await
            }))
        }

        fn connection_events(
            &self,
        ) -> BackendFuture<'_, Result<broadcast::Receiver<ConnectionEvent>, BluetoothError>>
        {
            Box::pin(ready(Ok(self.events.subscribe())))
        }
    }
}
