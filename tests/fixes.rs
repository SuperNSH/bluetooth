use nsh_bluetooth::{
    AdvertiseOptions, BluetoothError, Central, Characteristic, CharacteristicProperties,
    ConnectOptions, Descriptor, DeviceId, FakeBackend, FakeServerBackend, Server, ServerBackend,
    Service, Uuid,
};

fn uuid(input: &str) -> Uuid {
    Uuid::parse(input).unwrap()
}

fn service(service_uuid: &str, characteristic_uuid: &str) -> Service {
    Service {
        uuid: uuid(service_uuid),
        primary: true,
        characteristics: vec![Characteristic {
            uuid: uuid(characteristic_uuid),
            service_uuid: uuid(service_uuid),
            properties: CharacteristicProperties::NOTIFY,
            descriptors: vec![Descriptor {
                uuid: uuid("2902"),
                characteristic_uuid: uuid(characteristic_uuid),
                service_uuid: uuid(service_uuid),
                value: None,
            }],
            value: None,
        }],
        included_services: Vec::new(),
    }
}

async fn connected() -> (std::sync::Arc<FakeBackend>, Central, DeviceId) {
    let fake = FakeBackend::new();
    let id = DeviceId::new("watch");
    fake.set_services(&id, vec![service("180D", "2A37")]);
    let central = Central::new(fake.clone());
    central
        .device(&id)
        .connect(ConnectOptions::default())
        .await
        .unwrap();
    (fake, central, id)
}

#[tokio::test]
async fn services_are_discovered_again_after_a_reconnect() {
    let (fake, central, id) = connected().await;
    let device = central.device(&id);
    device.discover_services().await.unwrap();
    device.disconnect().await.unwrap();
    fake.set_services(&id, vec![service("180F", "2A19")]);
    device.connect(ConnectOptions::default()).await.unwrap();
    let services = device.discover_services().await.unwrap();
    assert_eq!(services[0].uuid, uuid("180F"));
}

#[tokio::test]
async fn a_peer_disconnect_forgets_the_services() {
    let (fake, central, id) = connected().await;
    let device = central.device(&id);
    device.discover_services().await.unwrap();
    fake.simulate_disconnect(&id);
    assert!(device.services().is_empty());
}

#[tokio::test]
async fn the_cccd_cannot_be_written_as_a_descriptor() {
    let (_fake, central, id) = connected().await;
    let device = central.device(&id);
    let services = device.discover_services().await.unwrap();
    let cccd = services[0].characteristics[0].descriptors[0].clone();
    let error: BluetoothError = device.write_descriptor(&cccd, &[1, 0]).await.unwrap_err();
    assert_eq!(error.code(), "ERR_BLUETOOTH_DESCRIPTOR_WRITE_NOT_ALLOWED");
}

#[tokio::test]
async fn is_advertising_asks_the_backend() {
    let fake = FakeServerBackend::new();
    let server = Server::new(fake.clone());
    server.advertise(AdvertiseOptions::default()).await.unwrap();
    ServerBackend::stop_advertising(&*fake).await.unwrap();
    assert!(!server.is_advertising().await);
}

#[tokio::test]
async fn system_devices_lists_connected_devices_only() {
    let (fake, central, id) = connected().await;
    fake.set_services(&DeviceId::new("elsewhere"), Vec::new());
    let found = central.system_devices(&[]).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, id);
}

#[tokio::test]
async fn an_included_service_must_be_served() {
    let server = Server::new(FakeServerBackend::new());
    let mut outer = service("180D", "2A37");
    outer.included_services = vec![uuid("180F")];
    let error = server.add_service(outer).await.unwrap_err();
    assert_eq!(error.code(), "ERR_BLUETOOTH_SERVICE_NOT_FOUND");
}
