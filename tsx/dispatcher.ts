import { asBluetoothError } from "./errors";

export interface DispatcherScanFilter {
  serviceUuids?: string[];
  deviceIds?: string[];
}

export interface DispatcherCharacteristic {
  uuid: string;
  serviceUuid: string;
}

export interface DispatcherScanResult {
  id: string;
  name?: string | null;
  rssi?: number | null;
  advertisement: {
    localName?: string | null;
    manufacturerData?: Uint8Array | null;
    serviceUuids: string[];
    txPower?: number | null;
  };
}

export interface DispatcherNotification {
  deviceId: string;
  characteristic: { uuid: string; serviceUuid: string };
  value: Uint8Array;
}

export interface DispatcherGattRequest {
  serviceUuid: string;
  characteristicUuid: string;
  kind: string;
  offset: number;
  data?: Uint8Array | null;
  withResponse?: boolean | null;
}

export interface DispatcherEvent {
  kind: string;
  scanId?: number | null;
  adapterState?: string | null;
  scanResult?: DispatcherScanResult | null;
  deviceId?: string | null;
  connected?: boolean | null;
  notification?: DispatcherNotification | null;
  request?: DispatcherGattRequest | null;
  errorCode?: string | null;
}

export type DispatcherConnectionEvent =
  | { type: "connected"; id: string }
  | { type: "disconnected"; id: string };

export interface DispatcherNative {
  startEvents(): Promise<void>;
  stopEvents(): Promise<void>;
  nextEvent(): Promise<DispatcherEvent | null>;
  startScan(scanId: number, filter: { serviceUuids: string[]; deviceIds: string[] }): Promise<void>;
  stopScan(): Promise<void>;
  subscribeCharacteristic(id: string, characteristic: DispatcherCharacteristic): Promise<void>;
  unsubscribeCharacteristic(id: string, characteristic: DispatcherCharacteristic): Promise<void>;
  startServerEvents(): Promise<void>;
}

export const CHANNEL_CAPACITY = 256;

function done<T>(): IteratorResult<T> {
  return { value: undefined, done: true };
}

export class Channel<T> {
  private readonly values: T[] = [];
  private readonly waiters: Array<() => void> = [];
  private closed = false;
  private error: unknown = null;

  constructor(private readonly capacity = CHANNEL_CAPACITY) {}

  push(value: T): void {
    if (this.closed) return;
    if (this.values.length >= this.capacity) this.values.shift();
    this.values.push(value);
    this.wake();
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.wake();
  }

  fail(error: unknown): void {
    if (this.closed) return;
    this.error = error;
    this.closed = true;
    this.wake();
  }

  [Symbol.asyncIterator](): AsyncIterator<T> {
    return {
      next: async (): Promise<IteratorResult<T>> => {
        for (;;) {
          const value = this.values.shift();
          if (value !== undefined) return { value, done: false };
          if (this.error !== null) {
            const error = this.error;
            this.error = null;
            throw error;
          }
          if (this.closed) return done();
          await new Promise<void>((resolve) => this.waiters.push(resolve));
        }
      },
      return: async (): Promise<IteratorResult<T>> => {
        this.close();
        return done();
      },
    };
  }

  private wake(): void {
    const waiters = this.waiters.splice(0);
    for (const wake of waiters) wake();
  }
}

class Group<T> {
  private readonly channels = new Set<Channel<T>>();

  subscribe(): Channel<T> {
    const channel = new Channel<T>();
    this.channels.add(channel);
    return channel;
  }

  push(value: T): void {
    for (const channel of this.channels) channel.push(value);
  }

  closeAll(): void {
    for (const channel of this.channels) channel.close();
    this.channels.clear();
  }

  failAll(error: unknown): void {
    for (const channel of this.channels) channel.fail(error);
    this.channels.clear();
  }
}

function notificationKey(deviceId: string, characteristic: DispatcherCharacteristic): string {
  return `${deviceId}|${characteristic.serviceUuid}|${characteristic.uuid}`;
}

export class Dispatcher {
  private readonly adapter = new Group<string>();
  private readonly connections = new Group<DispatcherConnectionEvent>();
  private readonly requestGroup = new Group<DispatcherGattRequest>();
  private readonly notifications = new Map<string, Channel<DispatcherNotification>>();
  private scan: { id: number; channel: Channel<DispatcherScanResult> } | null = null;
  private nextScanId = 0;
  private ready: Promise<void> | null = null;
  private server: Promise<void> | null = null;
  private stopped = false;

  constructor(private readonly native: DispatcherNative) {}

  adapterStates(): AsyncIterable<string> {
    const channel = this.adapter.subscribe();
    this.ensureLoop();
    return channel;
  }

  connectionEvents(): AsyncIterable<DispatcherConnectionEvent> {
    const channel = this.connections.subscribe();
    this.ensureLoop();
    return channel;
  }

  requests(): AsyncIterable<DispatcherGattRequest> {
    const channel = this.requestGroup.subscribe();
    this.ensureServer();
    return channel;
  }

  async startScan(
    filter: DispatcherScanFilter,
  ): Promise<AsyncIterable<DispatcherScanResult>> {
    await this.ensureLoop();
    const id = this.nextScanId;
    this.nextScanId += 1;
    this.scan?.channel.close();
    const channel = new Channel<DispatcherScanResult>();
    this.scan = { id, channel };
    try {
      await this.native.startScan(id, {
        serviceUuids: [...(filter.serviceUuids ?? [])],
        deviceIds: [...(filter.deviceIds ?? [])],
      });
    } catch (error) {
      channel.fail(error);
      if (this.scan?.channel === channel) this.scan = null;
      throw error;
    }
    return channel;
  }

  async stopScan(): Promise<void> {
    await this.native.stopScan();
  }

  async subscribe(
    id: string,
    characteristic: DispatcherCharacteristic,
  ): Promise<AsyncIterable<DispatcherNotification>> {
    await this.ensureLoop();
    const key = notificationKey(id, characteristic);
    this.notifications.get(key)?.close();
    const channel = new Channel<DispatcherNotification>();
    this.notifications.set(key, channel);
    try {
      await this.native.subscribeCharacteristic(id, characteristic);
    } catch (error) {
      channel.fail(error);
      this.notifications.delete(key);
      throw error;
    }
    return channel;
  }

  async unsubscribe(id: string, characteristic: DispatcherCharacteristic): Promise<void> {
    await this.native.unsubscribeCharacteristic(id, characteristic);
    const key = notificationKey(id, characteristic);
    this.notifications.get(key)?.close();
    this.notifications.delete(key);
  }

  async stop(): Promise<void> {
    this.stopped = true;
    this.closeChannels();
    this.ready = null;
    this.server = null;
    await this.native.stopEvents();
  }

  private ensureLoop(): Promise<void> {
    if (this.stopped) return Promise.resolve();
    if (this.ready === null) {
      const ready = (async () => {
        await this.native.startEvents();
        this.runLoop();
      })();
      this.ready = ready;
      void ready.catch((error: unknown) => {
        this.failChannels(error);
        if (this.ready === ready) this.ready = null;
      });
    }
    return this.ready;
  }

  private runLoop(): void {
    void (async () => {
      for (;;) {
        const event = await this.native.nextEvent();
        if (event === null) {
          this.closeChannels();
          return;
        }
        this.route(event);
      }
    })().catch((error: unknown) => {
      this.failChannels(error);
      this.ready = null;
    });
  }

  private ensureServer(): void {
    if (this.server !== null) return;
    this.server = this.ensureLoop()
      .then(() => this.native.startServerEvents())
      .catch((error: unknown) => {
        this.requestGroup.failAll(error);
        this.server = null;
      });
  }

  private route(event: DispatcherEvent): void {
    switch (event.kind) {
      case "adapterState":
        this.adapter.push(event.adapterState ?? "unknown");
        return;
      case "scanResult": {
        const scan = this.scan;
        if (scan !== null && event.scanResult != null && event.scanId === scan.id) {
          scan.channel.push(event.scanResult);
        }
        return;
      }
      case "scanEnded": {
        const scan = this.scan;
        if (scan !== null && event.scanId === scan.id) {
          if (event.errorCode != null) scan.channel.fail(asBluetoothError({ code: event.errorCode }));
          else scan.channel.close();
          this.scan = null;
        }
        return;
      }
      case "connected":
      case "disconnected":
        this.connections.push({ type: event.kind, id: event.deviceId ?? "" });
        return;
      case "notification": {
        const notification = event.notification;
        if (notification == null) return;
        const key = notificationKey(notification.deviceId, notification.characteristic);
        this.notifications.get(key)?.push(notification);
        return;
      }
      case "gattRequest":
        if (event.request != null) this.requestGroup.push(event.request);
        return;
      default:
        return;
    }
  }

  private closeChannels(): void {
    this.adapter.closeAll();
    this.connections.closeAll();
    this.requestGroup.closeAll();
    this.scan?.channel.close();
    this.scan = null;
    for (const channel of this.notifications.values()) channel.close();
    this.notifications.clear();
  }

  private failChannels(error: unknown): void {
    this.adapter.failAll(error);
    this.connections.failAll(error);
    this.requestGroup.failAll(error);
    this.scan?.channel.fail(error);
    this.scan = null;
    for (const channel of this.notifications.values()) channel.fail(error);
    this.notifications.clear();
  }
}
