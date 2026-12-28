import {
  NativeBluetooth,
  type NativeAdvertiseOptions,
  type NativeCharacteristic,
  type NativeDescriptor,
  type NativeGattRequest,
  type NativeScanResult,
  type NativeService,
} from "nsh-bluetooth/native";
import type { CentralBackend, ServerBackend } from "./backend";
import { Dispatcher, type DispatcherNative } from "./dispatcher";
import { asBluetoothError } from "./errors";
import type {
  AdapterState,
  AdvertiseOptions,
  Characteristic,
  CharacteristicProperties,
  ConnectionEvent,
  Descriptor,
  DeviceId,
  DeviceInfo,
  GattRequest,
  RequestDeviceOptions,
  ScanFilter,
  ScanResult,
  Service,
  Uuid,
  ValueNotification,
  WriteType,
} from "./types";

export function rustBackend(): CentralBackend & ServerBackend {
  return new RustBackend();
}

function encodeProperties(properties: CharacteristicProperties): number {
  let bits = 0;
  if (properties.broadcast === true) bits |= 0x01;
  if (properties.read === true) bits |= 0x02;
  if (properties.writeNoResponse === true) bits |= 0x04;
  if (properties.write === true) bits |= 0x08;
  if (properties.notify === true) bits |= 0x10;
  if (properties.indicate === true) bits |= 0x20;
  if (properties.authenticatedSignedWrites === true) bits |= 0x40;
  if (properties.extendedProperties === true) bits |= 0x80;
  if (properties.reliableWrite === true) bits |= 0x100;
  if (properties.writableAuxiliary === true) bits |= 0x200;
  return bits;
}

function decodeProperties(bits: number): CharacteristicProperties {
  return {
    broadcast: (bits & 0x01) !== 0,
    read: (bits & 0x02) !== 0,
    writeNoResponse: (bits & 0x04) !== 0,
    write: (bits & 0x08) !== 0,
    notify: (bits & 0x10) !== 0,
    indicate: (bits & 0x20) !== 0,
    authenticatedSignedWrites: (bits & 0x40) !== 0,
    extendedProperties: (bits & 0x80) !== 0,
    reliableWrite: (bits & 0x100) !== 0,
    writableAuxiliary: (bits & 0x200) !== 0,
  };
}

function toNativeDescriptor(descriptor: Descriptor): NativeDescriptor {
  return {
    uuid: descriptor.uuid,
    characteristicUuid: descriptor.characteristicUuid,
    serviceUuid: descriptor.serviceUuid,
    value: descriptor.value,
  };
}

function fromNativeDescriptor(descriptor: NativeDescriptor): Descriptor {
  return {
    uuid: descriptor.uuid as Uuid,
    characteristicUuid: descriptor.characteristicUuid as Uuid,
    serviceUuid: descriptor.serviceUuid as Uuid,
    value: descriptor.value == null ? undefined : new Uint8Array(descriptor.value),
  };
}

function toNativeCharacteristic(characteristic: Characteristic): NativeCharacteristic {
  return {
    uuid: characteristic.uuid,
    serviceUuid: characteristic.serviceUuid,
    properties: encodeProperties(characteristic.properties),
    descriptors: characteristic.descriptors.map(toNativeDescriptor),
    value: characteristic.value ?? undefined,
  };
}

function fromNativeCharacteristic(characteristic: NativeCharacteristic): Characteristic {
  return {
    uuid: characteristic.uuid as Uuid,
    serviceUuid: characteristic.serviceUuid as Uuid,
    properties: decodeProperties(characteristic.properties),
    descriptors: characteristic.descriptors.map(fromNativeDescriptor),
    value: characteristic.value ?? undefined,
  };
}

function toNativeService(service: Service): NativeService {
  return {
    uuid: service.uuid,
    primary: service.primary,
    characteristics: service.characteristics.map(toNativeCharacteristic),
    includedServices: [...service.includedServices],
  };
}

function fromNativeService(service: NativeService): Service {
  return {
    uuid: service.uuid as Uuid,
    primary: service.primary,
    characteristics: service.characteristics.map(fromNativeCharacteristic),
    includedServices: service.includedServices.map((uuid) => uuid as Uuid),
  };
}

function fromNativeScanResult(result: NativeScanResult): ScanResult {
  return {
    id: result.id as DeviceId,
    name: result.name ?? undefined,
    rssi: result.rssi ?? undefined,
    advertisement: {
      localName: result.advertisement.localName ?? undefined,
      manufacturerData:
        result.advertisement.manufacturerData == null
          ? undefined
          : new Uint8Array(result.advertisement.manufacturerData),
      serviceUuids: result.advertisement.serviceUuids.map((uuid) => uuid as Uuid),
      txPower: result.advertisement.txPower ?? undefined,
    },
  };
}

function nativeFilter(filter: ScanFilter): { serviceUuids: string[]; deviceIds: string[] } {
  return {
    serviceUuids: (filter.serviceUuids ?? []).map(String),
    deviceIds: (filter.deviceIds ?? []).map(String),
  };
}

function nativeAdvertiseOptions(options: AdvertiseOptions): NativeAdvertiseOptions {
  return {
    localName: options.localName,
    serviceUuids: options.serviceUuids.map(String),
  };
}

function fromNativeRequest(request: NativeGattRequest): GattRequest {
  const serviceUuid = request.serviceUuid as Uuid;
  const characteristicUuid = request.characteristicUuid as Uuid;
  if (request.kind === "write") {
    return {
      serviceUuid,
      characteristicUuid,
      kind: {
        type: "write",
        offset: request.offset,
        data: request.data == null ? new Uint8Array(0) : new Uint8Array(request.data),
        withResponse: request.withResponse ?? false,
      },
    };
  }
  return {
    serviceUuid,
    characteristicUuid,
    kind: { type: "read", offset: request.offset },
  };
}

async function* mapStream<T, U>(
  source: AsyncIterable<T>,
  map: (value: T) => U,
): AsyncIterable<U> {
  try {
    for await (const value of source) yield map(value);
  } catch (error) {
    throw asBluetoothError(error);
  }
}

class RustBackend implements CentralBackend, ServerBackend {
  private readonly native = new NativeBluetooth();
  private readonly dispatcher: Dispatcher;

  constructor() {
    const native: DispatcherNative = {
      startEvents: () => this.native.startEvents(),
      stopEvents: () => this.native.stopEvents(),
      nextEvent: () => this.native.nextEvent(),
      startScan: (scanId, filter) => this.native.startScan(scanId, filter),
      stopScan: () => this.native.stopScan(),
      subscribeCharacteristic: (id, characteristic) =>
        this.native.subscribeCharacteristic(id, characteristic as NativeCharacteristic),
      unsubscribeCharacteristic: (id, characteristic) =>
        this.native.unsubscribeCharacteristic(id, characteristic as NativeCharacteristic),
      startServerEvents: () => this.native.startServerEvents(),
    };
    this.dispatcher = new Dispatcher(native);
  }

  adapterState(): Promise<AdapterState> {
    return this.settle(async () => (await this.native.adapterState()) as AdapterState);
  }

  stateChanges(): AsyncIterable<AdapterState> {
    return mapStream(this.dispatcher.adapterStates(), (state) => state as AdapterState);
  }

  async startScan(filter: ScanFilter): Promise<AsyncIterable<ScanResult>> {
    return this.settle(async () =>
      mapStream(await this.dispatcher.startScan(nativeFilter(filter)), fromNativeScanResult),
    );
  }

  stopScan(): Promise<void> {
    return this.settle(() => this.dispatcher.stopScan());
  }

  systemDevices(uuids: Uuid[]): Promise<DeviceInfo[]> {
    return this.settle(async () =>
      (await this.native.systemDevices(uuids.map(String))).map((device) => ({
        id: device.id as DeviceId,
        name: device.name ?? undefined,
      })),
    );
  }

  connect(id: DeviceId): Promise<void> {
    return this.settle(() => this.native.connect(id));
  }

  cancelConnect(id: DeviceId): Promise<void> {
    return this.settle(() => this.native.cancelConnect(id));
  }

  requestDevice(options: RequestDeviceOptions): Promise<DeviceInfo> {
    return this.settle(async () => {
      const device = await this.native.requestDevice({
        filters: (options.filters ?? []).map((filter) => ({
          serviceUuids: (filter.serviceUuids ?? []).map(String),
          name: filter.name,
          namePrefix: filter.namePrefix,
        })),
        optionalServices: (options.optionalServices ?? []).map(String),
      });
      return { id: device.id as DeviceId, name: device.name ?? undefined };
    });
  }

  disconnect(id: DeviceId): Promise<void> {
    return this.settle(() => this.native.disconnect(id));
  }

  isConnected(id: DeviceId): Promise<boolean> {
    return this.settle(() => this.native.isConnected(id));
  }

  readRssi(id: DeviceId): Promise<number> {
    return this.settle(() => this.native.readRssi(id));
  }

  requestMtu(id: DeviceId, mtu: number): Promise<number> {
    return this.settle(() => this.native.requestMtu(id, mtu));
  }

  discoverServices(id: DeviceId): Promise<Service[]> {
    return this.settle(async () =>
      (await this.native.discoverServices(id)).map(fromNativeService),
    );
  }

  readCharacteristic(id: DeviceId, characteristic: Characteristic): Promise<Uint8Array> {
    return this.settle(() =>
      this.native.readCharacteristic(id, toNativeCharacteristic(characteristic)),
    );
  }

  writeCharacteristic(
    id: DeviceId,
    characteristic: Characteristic,
    value: Uint8Array,
    writeType: WriteType,
  ): Promise<void> {
    return this.settle(() =>
      this.native.writeCharacteristic(
        id,
        toNativeCharacteristic(characteristic),
        value,
        writeType === "withResponse",
      ),
    );
  }

  async subscribeCharacteristic(
    id: DeviceId,
    characteristic: Characteristic,
  ): Promise<AsyncIterable<ValueNotification>> {
    const native = toNativeCharacteristic(characteristic);
    return this.settle(async () =>
      mapStream(await this.dispatcher.subscribe(id, native), (notification) => ({
        characteristic: fromNativeCharacteristic(notification.characteristic as NativeCharacteristic),
        value: notification.value,
      })),
    );
  }

  unsubscribeCharacteristic(id: DeviceId, characteristic: Characteristic): Promise<void> {
    return this.settle(() =>
      this.dispatcher.unsubscribe(id, toNativeCharacteristic(characteristic)),
    );
  }

  readDescriptor(id: DeviceId, descriptor: Descriptor): Promise<Uint8Array> {
    return this.settle(() => this.native.readDescriptor(id, toNativeDescriptor(descriptor)));
  }

  writeDescriptor(id: DeviceId, descriptor: Descriptor, value: Uint8Array): Promise<void> {
    return this.settle(() =>
      this.native.writeDescriptor(id, toNativeDescriptor(descriptor), value),
    );
  }

  connectionEvents(): AsyncIterable<ConnectionEvent> {
    return mapStream(this.dispatcher.connectionEvents(), (event) => ({
      type: event.type,
      id: event.id as DeviceId,
    }));
  }

  addService(service: Service): Promise<void> {
    return this.settle(() => this.native.addService(toNativeService(service)));
  }

  removeService(uuid: Uuid): Promise<void> {
    return this.settle(() => this.native.removeService(uuid));
  }

  startAdvertising(options: AdvertiseOptions): Promise<void> {
    return this.settle(() => this.native.startAdvertising(nativeAdvertiseOptions(options)));
  }

  stopAdvertising(): Promise<void> {
    return this.settle(() => this.native.stopAdvertising());
  }

  isAdvertising(): Promise<boolean> {
    return this.settle(() => this.native.isAdvertising());
  }

  setCharacteristicValue(
    serviceUuid: Uuid,
    characteristicUuid: Uuid,
    value: Uint8Array,
  ): Promise<void> {
    return this.settle(() =>
      this.native.setCharacteristicValue(serviceUuid, characteristicUuid, value),
    );
  }

  notify(serviceUuid: Uuid, characteristicUuid: Uuid, value: Uint8Array): Promise<void> {
    return this.settle(() => this.native.notify(serviceUuid, characteristicUuid, value));
  }

  requests(): AsyncIterable<GattRequest> {
    return mapStream(this.dispatcher.requests(), fromNativeRequest);
  }

  private async settle<T>(operation: () => Promise<T>): Promise<T> {
    try {
      return await operation();
    } catch (error) {
      throw asBluetoothError(error);
    }
  }
}
