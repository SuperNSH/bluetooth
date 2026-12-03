import type { CentralBackend } from "./backend.js";
import { unsupportedBackend } from "./backend.js";
import { asBluetoothError, bluetoothError } from "./errors.js";
import type {
  AdapterState,
  Characteristic,
  ConnectionEvent,
  Descriptor,
  DeviceId,
  DeviceInfo,
  ScanFilter,
  ScanResult,
  Service,
  Uuid,
  ValueNotification,
  WriteType,
} from "./types.js";
import { cloneCharacteristic, cloneService, cloneServices, parseUuid } from "./types.js";

const NEVER_SETTLES: Promise<never> = new Promise<never>(() => {});

export type ScanStream = AsyncIterable<ScanResult> & { stop(): Promise<void> };

export interface ConnectOptions {
  timeout?: number;
  maxAttempts?: number;
}

interface ScanGate {
  next: number;
  active: number | null;
}

interface DeviceState {
  services: Service[] | undefined;
}

interface CancelSlot {
  cancel: () => void;
}

interface CentralShared {
  backend: CentralBackend;
  scan: ScanGate;
  devices: Map<string, DeviceState>;
  connects: Map<string, Set<CancelSlot>>;
}

export class Central {
  private readonly shared: CentralShared;

  constructor(backend: CentralBackend) {
    this.shared = {
      backend,
      scan: { next: 0, active: null },
      devices: new Map(),
      connects: new Map(),
    };
  }

  async isSupported(): Promise<boolean> {
    try {
      return (await this.shared.backend.adapterState()) !== "unsupported";
    } catch (error) {
      return asBluetoothError(error).code !== "ERR_BLUETOOTH_UNSUPPORTED";
    }
  }

  state(): Promise<AdapterState> {
    return this.shared.backend.adapterState();
  }

  stateChanges(): AsyncIterable<AdapterState> {
    return this.shared.backend.stateChanges();
  }

  connectionEvents(): AsyncIterable<ConnectionEvent> {
    return this.shared.backend.connectionEvents();
  }

  async scan(filter: ScanFilter = {}): Promise<ScanStream> {
    const gate = this.shared.scan;
    if (gate.active !== null) throw bluetoothError("ERR_BLUETOOTH_IN_PROGRESS");
    const generation = gate.next;
    gate.next += 1;
    gate.active = generation;
    let results: AsyncIterable<ScanResult>;
    try {
      results = await this.shared.backend.startScan(filter);
    } catch (error) {
      this.endScan(generation);
      throw error;
    }
    return this.relay(results, generation);
  }

  async stopScan(): Promise<void> {
    const active = this.shared.scan.active;
    if (active === null) return;
    await this.shared.backend.stopScan().catch(() => {});
    this.endScan(active);
  }

  private endScan(generation: number): void {
    if (this.shared.scan.active === generation) this.shared.scan.active = null;
  }

  private relay(results: AsyncIterable<ScanResult>, generation: number): ScanStream {
    const shared = this.shared;
    const iterator = results[Symbol.asyncIterator]();
    let done = false;
    const end = async (): Promise<void> => {
      done = true;
      if (shared.scan.active !== generation) return;
      await shared.backend.stopScan().catch(() => {});
      if (shared.scan.active === generation) shared.scan.active = null;
    };
    const stop = async (): Promise<void> => {
      if (done) return;
      await end();
    };
    return {
      stop,
      [Symbol.asyncIterator]: () => ({
        async next(): Promise<IteratorResult<ScanResult>> {
          if (done) return { value: undefined, done: true };
          const result = await iterator.next();
          if (result.done) {
            await end();
            return { value: undefined, done: true };
          }
          return result;
        },
        return: (): Promise<IteratorResult<ScanResult>> =>
          stop().then(() => ({ value: undefined, done: true })),
      }),
    };
  }

  systemDevices(uuids: Uuid[]): Promise<DeviceInfo[]> {
    return this.shared.backend.systemDevices(uuids);
  }

  device(id: DeviceId | string): Device {
    const key = id as string;
    let state = this.shared.devices.get(key);
    if (state === undefined) {
      state = { services: undefined };
      this.shared.devices.set(key, state);
    }
    return new Device(this.shared, key as DeviceId, state);
  }
}

export class Device {
  readonly id: DeviceId;
  private readonly shared: CentralShared;
  private readonly state: DeviceState;

  constructor(shared: CentralShared, id: DeviceId, state: DeviceState) {
    this.shared = shared;
    this.id = id;
    this.state = state;
  }

  async connect(options: ConnectOptions = {}): Promise<void> {
    if (options.timeout === 0) throw bluetoothError("ERR_BLUETOOTH_TIMEOUT");
    let attemptsLeft = Math.max(1, options.maxAttempts ?? 1);
    const deadline = options.timeout === undefined ? undefined : Date.now() + options.timeout;
    const cancelled = bluetoothError("ERR_BLUETOOTH_CANCELLED");
    const timedOut = bluetoothError("ERR_BLUETOOTH_TIMEOUT");
    let rejectCancel: ((reason: unknown) => void) | undefined;
    const cancelSignal = new Promise<never>((_, reject) => {
      rejectCancel = reject;
    });
    cancelSignal.catch(() => {});
    const slot: CancelSlot = { cancel: () => rejectCancel?.(cancelled) };
    const waiting = this.shared.connects.get(this.id) ?? new Set<CancelSlot>();
    this.shared.connects.set(this.id, waiting);
    waiting.add(slot);
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      for (;;) {
        const remaining = deadline === undefined ? Number.POSITIVE_INFINITY : deadline - Date.now();
        if (remaining <= 0) throw timedOut;
        const attempt = Promise.resolve().then(() => this.shared.backend.connect(this.id));
        const timeoutSignal: Promise<never> =
          deadline === undefined
            ? NEVER_SETTLES
            : new Promise<never>((_, reject) => {
                timer = setTimeout(() => reject(timedOut), remaining);
              });
        attempt.catch(() => {});
        timeoutSignal.catch(() => {});
        try {
          await Promise.race([attempt, timeoutSignal, cancelSignal]);
          return;
        } catch (error) {
          if (error === timedOut || error === cancelled) throw error;
          const coded = asBluetoothError(error);
          if (coded.code === "ERR_BLUETOOTH_CONNECT_FAILED" && coded.status === 133 && attemptsLeft > 1) {
            attemptsLeft -= 1;
            continue;
          }
          throw coded;
        } finally {
          if (timer !== undefined) clearTimeout(timer);
        }
      }
    } finally {
      waiting.delete(slot);
      if (waiting.size === 0) this.shared.connects.delete(this.id);
    }
  }

  async cancelConnect(): Promise<void> {
    const waiting = this.shared.connects.get(this.id);
    if (waiting === undefined) return;
    for (const slot of [...waiting]) slot.cancel();
  }

  async disconnect(): Promise<void> {
    return this.shared.backend.disconnect(this.id);
  }

  isConnected(): Promise<boolean> {
    return this.shared.backend.isConnected(this.id);
  }

  readRssi(): Promise<number> {
    return this.shared.backend.readRssi(this.id);
  }

  requestMtu(mtu: number): Promise<number> {
    return this.shared.backend.requestMtu(this.id, mtu);
  }

  async discoverServices(): Promise<Service[]> {
    if (this.state.services !== undefined) return cloneServices(this.state.services);
    const services = await this.shared.backend.discoverServices(this.id);
    this.state.services = cloneServices(services);
    return cloneServices(this.state.services);
  }

  get services(): Service[] {
    return this.state.services === undefined ? [] : cloneServices(this.state.services);
  }

  service(uuid: string): Service {
    const parsed = parseUuid(uuid);
    const services = this.discovered();
    const service = services.find((candidate) => candidate.uuid === parsed);
    if (service === undefined) throw bluetoothError("ERR_BLUETOOTH_SERVICE_NOT_FOUND");
    return cloneService(service);
  }

  characteristic(uuid: string): Characteristic {
    return this.knownCharacteristic(uuid);
  }

  async read(uuid: string): Promise<Uint8Array> {
    const characteristic = this.knownCharacteristic(uuid);
    await this.requireConnected();
    return this.shared.backend.readCharacteristic(this.id, characteristic);
  }

  async write(uuid: string, value: Uint8Array, writeType: WriteType = "withResponse"): Promise<void> {
    const characteristic = this.knownCharacteristic(uuid);
    await this.requireConnected();
    await this.shared.backend.writeCharacteristic(this.id, characteristic, value, writeType);
  }

  async subscribe(uuid: string): Promise<AsyncIterable<ValueNotification>> {
    const characteristic = this.knownCharacteristic(uuid);
    await this.requireConnected();
    return this.shared.backend.subscribeCharacteristic(this.id, characteristic);
  }

  async unsubscribe(uuid: string): Promise<void> {
    const characteristic = this.knownCharacteristic(uuid);
    await this.requireConnected();
    await this.shared.backend.unsubscribeCharacteristic(this.id, characteristic);
  }

  async readDescriptor(uuid: string): Promise<Uint8Array> {
    const descriptor = this.knownDescriptor(uuid);
    await this.requireConnected();
    return this.shared.backend.readDescriptor(this.id, descriptor);
  }

  async writeDescriptor(uuid: string, value: Uint8Array): Promise<void> {
    const descriptor = this.knownDescriptor(uuid);
    await this.requireConnected();
    await this.shared.backend.writeDescriptor(this.id, descriptor, value);
  }

  private discovered(): Service[] {
    if (this.state.services === undefined) {
      throw bluetoothError("ERR_BLUETOOTH_SERVICES_NOT_DISCOVERED");
    }
    return this.state.services;
  }

  private knownCharacteristic(uuid: string): Characteristic {
    const parsed = parseUuid(uuid);
    const services = this.discovered();
    for (const service of services) {
      const characteristic = service.characteristics.find((candidate) => candidate.uuid === parsed);
      if (characteristic !== undefined) return cloneCharacteristic(characteristic);
    }
    throw bluetoothError("ERR_BLUETOOTH_CHARACTERISTIC_NOT_FOUND");
  }

  private knownDescriptor(uuid: string): Descriptor {
    const parsed = parseUuid(uuid);
    const services = this.discovered();
    for (const service of services) {
      for (const characteristic of service.characteristics) {
        const descriptor = characteristic.descriptors.find((candidate) => candidate.uuid === parsed);
        if (descriptor !== undefined) return { ...descriptor };
      }
    }
    throw bluetoothError("ERR_BLUETOOTH_DESCRIPTOR_NOT_FOUND");
  }

  private async requireConnected(): Promise<void> {
    if (!(await this.shared.backend.isConnected(this.id))) {
      throw bluetoothError("ERR_BLUETOOTH_DISCONNECTED");
    }
  }
}

export function platformCentral(backend?: CentralBackend): Central {
  return new Central(backend ?? unsupportedBackend);
}
