#![cfg(target_family = "wasm")]

use std::time::Duration;

use nsh_bluetooth::{
    AdapterState, Central, ConnectOptions, DeviceFilter, ErrorKind, RequestDeviceOptions, Uuid,
    WriteType,
};
use tokio::sync::broadcast::error::RecvError;
use wasm_bindgen::prelude::*;
use wasm_bindgen_test::wasm_bindgen_test;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = "eval")]
    fn evaluate(source: &str) -> JsValue;
}

const BROWSER: &str = r#"(() => {
  const view = (bytes) => new DataView(new Uint8Array(bytes).buffer);
  const none = () => Promise.reject(Object.assign(new Error("none"), { name: "NotFoundError" }));
  const target = (object) => {
    const listeners = {};
    object.addEventListener = (type, listener) => (listeners[type] ||= new Set()).add(listener);
    object.removeEventListener = (type, listener) => listeners[type]?.delete(listener);
    object.emit = (type) => [...(listeners[type] ?? [])].forEach((listener) => listener({ target: object }));
    return object;
  };
  const characteristic = target({
    uuid: "00002a37-0000-1000-8000-00805f9b34fb",
    properties: { read: true, write: true, notify: true },
    readValue: () => Promise.resolve(view([6, 66])),
    writeValueWithResponse: (data) => { globalThis.written = Array.from(data).join(); return Promise.resolve(); },
    getDescriptors: none,
    startNotifications() { this.value = view([1]); this.emit("characteristicvaluechanged"); return Promise.resolve(this); },
    stopNotifications() { return Promise.resolve(this); },
  });
  const service = {
    uuid: "0000180d-0000-1000-8000-00805f9b34fb",
    isPrimary: true,
    getCharacteristics: () => Promise.resolve([characteristic]),
    getIncludedServices: none,
  };
  const device = target({ id: "watch-1", name: "Watch" });
  device.gatt = {
    connected: false,
    connect() { this.connected = true; return Promise.resolve(this); },
    disconnect() { this.connected = false; device.emit("gattserverdisconnected"); },
    getPrimaryServices: () => Promise.resolve([service]),
  };
  const bluetooth = target({
    getAvailability: () => Promise.resolve(true),
    requestDevice: (options) => {
      globalThis.requested = JSON.stringify(options);
      return globalThis.dismissed ? none() : Promise.resolve(device);
    },
  });
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { bluetooth } });
})()"#;

fn global(name: &str) -> String {
    evaluate(&format!("String(globalThis.{name})"))
        .as_string()
        .unwrap_or_default()
}

#[wasm_bindgen_test]
async fn the_browser_backend_chooses_a_device_and_talks_to_it() {
    evaluate(BROWSER);
    let central = Central::platform_central();
    assert_eq!(central.state().await.unwrap(), AdapterState::On);
    central.state_changes().await.unwrap();

    let chosen = central
        .request_device(RequestDeviceOptions {
            filters: vec![DeviceFilter {
                service_uuids: vec![Uuid::parse("180D").unwrap()],
                name: None,
                name_prefix: Some("Wa".to_owned()),
            }],
            optional_services: vec![Uuid::parse("180F").unwrap()],
        })
        .await
        .unwrap();
    assert_eq!(chosen.id.as_str(), "watch-1");
    assert_eq!(chosen.name.as_deref(), Some("Watch"));
    assert_eq!(
        global("requested"),
        r#"{"filters":[{"services":["0000180d-0000-1000-8000-00805f9b34fb"],"namePrefix":"Wa"}],"optionalServices":["0000180f-0000-1000-8000-00805f9b34fb"]}"#
    );

    let device = central.device(&chosen.id);
    device
        .connect(ConnectOptions {
            timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        })
        .await
        .unwrap();
    let services = device.discover_services().await.unwrap();
    let characteristic = services[0].characteristics[0].clone();
    assert!(characteristic.descriptors.is_empty());
    assert_eq!(
        device.read_characteristic(&characteristic).await.unwrap(),
        vec![6, 66]
    );
    device
        .write_characteristic(&characteristic, &[9, 8], WriteType::WithResponse)
        .await
        .unwrap();
    assert_eq!(global("written"), "9,8");

    let mut values = device
        .subscribe_characteristic(&characteristic)
        .await
        .unwrap();
    assert_eq!(values.recv().await.unwrap().value, vec![1]);
    device.disconnect().await.unwrap();
    assert!(matches!(values.recv().await, Err(RecvError::Closed)));

    evaluate("globalThis.dismissed = true");
    let error = central
        .request_device(RequestDeviceOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert_eq!(
        global("requested"),
        r#"{"acceptAllDevices":true,"optionalServices":[]}"#
    );
}
