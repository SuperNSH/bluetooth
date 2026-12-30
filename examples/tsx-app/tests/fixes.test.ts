import { expect, test } from "nsh/test";
import {
  Central,
  Server,
  createMemoryBackend,
  createMemoryServerBackend,
  bluetoothError,
  parseUuid,
  type CentralBackend,
  type Service,
} from "nsh-bluetooth";
import { collect, deviceId, expectReject } from "./helpers";

function service(serviceId: string, characteristicId: string): Service {
  const serviceUuid = parseUuid(serviceId);
  const characteristicUuid = parseUuid(characteristicId);
  return {
    uuid: serviceUuid,
    primary: true,
    includedServices: [],
    characteristics: [
      {
        uuid: characteristicUuid,
        serviceUuid,
        properties: { notify: true },
        descriptors: [{ uuid: parseUuid("2902"), characteristicUuid, serviceUuid }],
      },
    ],
  };
}

async function connected() {
  const backend = createMemoryBackend();
  const id = deviceId("watch");
  backend.setServices(id, [service("180d", "2a37")]);
  const device = new Central(backend).device(id);
  await device.connect();
  return { backend, device, id };
}

test("services_are_discovered_again_after_a_reconnect", async () => {
  const { backend, device, id } = await connected();
  await device.discoverServices();
  await device.disconnect();
  backend.setServices(id, [service("180f", "2a19")]);
  await device.connect();
  const services = await device.discoverServices();
  expect(services[0]!.uuid).toBe(parseUuid("180f"));
});

test("a_peer_disconnect_forgets_the_services", async () => {
  const { backend, device, id } = await connected();
  await device.discoverServices();
  backend.simulateDisconnect(id);
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(device.services).toHaveLength(0);
});

test("a_lost_connection_wins_over_forgotten_services", async () => {
  const { backend, device, id } = await connected();
  await device.discoverServices();
  backend.simulateDisconnect(id);
  await new Promise((resolve) => setTimeout(resolve, 20));
  await expectReject(device.read("2a37"), "ERR_BLUETOOTH_DISCONNECTED");
  await expectReject(device.readDescriptor("2902"), "ERR_BLUETOOTH_DISCONNECTED");
});

test("the_cccd_cannot_be_written_as_a_descriptor", async () => {
  const { device } = await connected();
  await device.discoverServices();
  await expectReject(device.writeDescriptor("2902", new Uint8Array([1, 0])), "ERR_BLUETOOTH_DESCRIPTOR_WRITE_NOT_ALLOWED");
});

test("a_connect_timeout_reaches_the_backend", async () => {
  const memory = createMemoryBackend();
  const id = deviceId("watch");
  memory.setServices(id, []);
  memory.holdConnect(id);
  await expectReject(new Central(memory).device(id).connect({ timeout: 20 }), "ERR_BLUETOOTH_TIMEOUT");
  expect(memory.cancelledConnects()).toEqual([id]);
});

test("a_connect_timeout_disconnects_a_backend_that_cannot_cancel", async () => {
  const memory = createMemoryBackend();
  const id = deviceId("watch");
  memory.setServices(id, []);
  memory.holdConnect(id);
  let disconnected = 0;
  const backend: CentralBackend = {
    ...memory,
    cancelConnect: undefined,
    disconnect: async (target) => {
      disconnected += 1;
      await memory.disconnect(target);
    },
  };
  await expectReject(new Central(backend).device(id).connect({ timeout: 20 }), "ERR_BLUETOOTH_TIMEOUT");
  expect(disconnected).toBe(1);
});

test("is_advertising_asks_the_backend", async () => {
  const backend = createMemoryServerBackend();
  const server = new Server(backend);
  await server.advertise({ serviceUuids: [] });
  await backend.stopAdvertising();
  await expect(server.isAdvertising()).resolves.toBe(false);
});

test("system_devices_lists_connected_devices_only", async () => {
  const { backend, id } = await connected();
  backend.setServices("elsewhere", []);
  const found = await backend.systemDevices([]);
  expect(found.map((device) => device.id)).toEqual([id]);
});

test("an_included_service_must_be_served", async () => {
  const server = new Server(createMemoryServerBackend());
  const outer = { ...service("180d", "2a37"), includedServices: [parseUuid("180f")] };
  await expectReject(server.addService(outer), "ERR_BLUETOOTH_SERVICE_NOT_FOUND");
});

test("a_cancelled_connect_reaches_the_backend", async () => {
  const backend = createMemoryBackend();
  const id = deviceId("watch");
  backend.setServices(id, []);
  backend.holdConnect(id);
  const device = new Central(backend).device(id);
  const connecting = expectReject(device.connect(), "ERR_BLUETOOTH_CANCELLED");
  await new Promise((resolve) => setTimeout(resolve, 0));
  await device.cancelConnect();
  await connecting;
  expect(backend.cancelledConnects()).toEqual([id]);
});

test("a_failed_scan_rejects_the_stream_with_its_code", async () => {
  const backend = createMemoryBackend();
  const central = new Central(backend);
  const stream = await central.scan({});
  const next = stream[Symbol.asyncIterator]().next();
  backend.failScan(bluetoothError("ERR_BLUETOOTH_POWERED_OFF"));
  await expectReject(next, "ERR_BLUETOOTH_POWERED_OFF");
  expect(stream.error()?.code).toBe("ERR_BLUETOOTH_POWERED_OFF");
  await central.scan({});
});

test("request_device_returns_a_matching_device", async () => {
  const backend = createMemoryBackend();
  const id = deviceId("watch");
  backend.addScannedDevice({ id, name: "watch", advertisement: { serviceUuids: [parseUuid("180d")] } });
  const central = new Central(backend);
  const options = { filters: [{ namePrefix: "wat" }], optionalServices: [parseUuid("180f")] };
  await expect(central.requestDevice(options)).resolves.toEqual({ id, name: "watch" });
  expect(backend.deviceRequests()).toEqual([options]);
  await expectReject(central.requestDevice({ filters: [{ name: "phone" }] }), "ERR_BLUETOOTH_CANCELLED");
});

test("a_chosen_device_connects_discovers_and_notifies", async () => {
  const backend = createMemoryBackend();
  const id = deviceId("watch");
  backend.addScannedDevice({ id, name: "watch", advertisement: { serviceUuids: [parseUuid("180d")] } });
  backend.setServices(id, [service("180d", "2a37")]);
  const central = new Central(backend);
  const options = { optionalServices: [parseUuid("180d"), parseUuid("180f"), parseUuid("180a")] };
  const chosen = await central.requestDevice(options);
  expect(backend.deviceRequests()).toEqual([options]);
  const device = central.device(chosen.id);
  await device.connect();
  const services = await device.discoverServices();
  const characteristic = device.characteristic(services[0]!.characteristics[0]!.uuid);
  const subscription = collect(await device.subscribe(characteristic.uuid));
  backend.injectNotification(id, characteristic, new Uint8Array([6, 66]));
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(subscription.items.map((item) => [...item.value])).toEqual([[6, 66]]);
  await device.unsubscribe(characteristic.uuid);
  await subscription.finished;
});

test("a_characteristic_can_be_named_by_its_service", async () => {
  const { backend, device, id } = await connected();
  const second = service("180f", "2a37");
  second.characteristics[0]!.value = new Uint8Array([1]);
  await device.disconnect();
  backend.setServices(id, [service("180d", "2a37"), second]);
  await device.connect();
  await device.discoverServices();
  const characteristic = device.characteristicIn("180f", "2a37");
  await expect(device.read(characteristic)).resolves.toEqual(new Uint8Array([1]));
  expect(device.descriptorIn("180f", "2a37", "2902").serviceUuid).toBe(parseUuid("180f"));
});

test("an_advertisement_the_platform_dropped_can_be_started_again", async () => {
  const backend = createMemoryServerBackend();
  const server = new Server(backend);
  await server.advertise({ serviceUuids: [] });
  backend.simulateAdvertisingStopped();
  await server.advertise({ serviceUuids: [] });
});
