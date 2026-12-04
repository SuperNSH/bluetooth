import { describe, expect, it, vi } from "vitest";
import {
  Channel,
  Dispatcher,
  type DispatcherCharacteristic,
  type DispatcherEvent,
  type DispatcherNative,
  type DispatcherScanFilter,
} from "../src/dispatcher.js";

class Source implements DispatcherNative {
  private readonly queue: Array<DispatcherEvent | null> = [];
  private waiter: ((event: DispatcherEvent | null) => void) | null = null;

  readonly startEvents = vi.fn(async () => {});
  readonly stopEvents = vi.fn(async () => {});
  readonly startScan = vi.fn(
    async (_scanId: number, _filter: DispatcherScanFilter) => {},
  );
  readonly stopScan = vi.fn(async () => {});
  readonly subscribeCharacteristic = vi.fn(
    async (_id: string, _characteristic: DispatcherCharacteristic) => {},
  );
  readonly unsubscribeCharacteristic = vi.fn(
    async (_id: string, _characteristic: DispatcherCharacteristic) => {},
  );
  readonly startServerEvents = vi.fn(async () => {});

  push(event: DispatcherEvent | null): void {
    if (this.waiter !== null) {
      const waiter = this.waiter;
      this.waiter = null;
      waiter(event);
      return;
    }
    this.queue.push(event);
  }

  end(): void {
    this.push(null);
  }

  nextEvent(): Promise<DispatcherEvent | null> {
    if (this.queue.length > 0) return Promise.resolve(this.queue.shift() ?? null);
    return new Promise((resolve) => {
      this.waiter = resolve;
    });
  }
}

async function first<T>(iterable: AsyncIterable<T>): Promise<T> {
  for await (const value of iterable) return value;
  throw new Error("stream ended");
}

async function rest<T>(iterable: AsyncIterable<T>): Promise<T[]> {
  const values: T[] = [];
  for await (const value of iterable) values.push(value);
  return values;
}

describe("dispatcher", () => {
  it("dispatcher_routes_scan_and_connection_concurrently", async () => {
    const source = new Source();
    const dispatcher = new Dispatcher(source);
    const connections = dispatcher.connectionEvents();
    const scans = await dispatcher.startScan({ serviceUuids: ["180d"] });

    source.push({
      kind: "scanResult",
      scanId: 0,
      scanResult: {
        id: "watch",
        name: "Watch",
        rssi: -42,
        advertisement: { serviceUuids: ["180d"] },
      },
    });
    source.push({ kind: "connected", deviceId: "watch", connected: true });

    expect((await first(scans)).id).toBe("watch");
    expect(await first(connections)).toEqual({ type: "connected", id: "watch" });
    expect(source.startScan).toHaveBeenCalledWith(0, {
      serviceUuids: ["180d"],
      deviceIds: [],
    });
  });

  it("dispatcher_closes_channels_on_null", async () => {
    const source = new Source();
    const dispatcher = new Dispatcher(source);
    const states = dispatcher.adapterStates();
    const connections = dispatcher.connectionEvents();
    const requests = dispatcher.requests();

    source.end();

    expect(await states[Symbol.asyncIterator]().next()).toEqual({ value: undefined, done: true });
    expect(await connections[Symbol.asyncIterator]().next()).toEqual({
      value: undefined,
      done: true,
    });
    expect(await requests[Symbol.asyncIterator]().next()).toEqual({
      value: undefined,
      done: true,
    });
  });

  it("dispatcher_ignores_a_stale_scan_ended", async () => {
    const source = new Source();
    const dispatcher = new Dispatcher(source);
    const firstScan = await dispatcher.startScan({});
    source.push({ kind: "scanEnded", scanId: 0 });
    expect(await firstScan[Symbol.asyncIterator]().next()).toEqual({
      value: undefined,
      done: true,
    });

    const secondScan = await dispatcher.startScan({});
    source.push({ kind: "scanEnded", scanId: 0 });
    source.push({
      kind: "scanResult",
      scanId: 1,
      scanResult: {
        id: "watch",
        advertisement: { serviceUuids: [] },
      },
    });
    expect((await first(secondScan)).id).toBe("watch");
    expect(source.startScan).toHaveBeenLastCalledWith(1, {
      serviceUuids: [],
      deviceIds: [],
    });
  });

  it("dispatcher_drops_oldest_on_overflow", async () => {
    const channel = new Channel<number>();
    for (let index = 0; index < 257; index += 1) channel.push(index);
    channel.close();
    const values = await rest(channel);
    expect(values).toHaveLength(256);
    expect(values[0]).toBe(1);
    expect(values[255]).toBe(256);
  });

  it("routes_notifications_to_the_matching_key", async () => {
    const source = new Source();
    const dispatcher = new Dispatcher(source);
    const characteristic = { uuid: "2a37", serviceUuid: "180d" };
    const subscribed = await dispatcher.subscribe("watch", characteristic);
    source.push({
      kind: "notification",
      notification: { deviceId: "watch", characteristic, value: new Uint8Array([7]) },
    });
    source.push({
      kind: "notification",
      notification: {
        deviceId: "other",
        characteristic,
        value: new Uint8Array([9]),
      },
    });
    const notification = await first(subscribed);
    expect(notification.deviceId).toBe("watch");
    expect([...notification.value]).toEqual([7]);
    await dispatcher.unsubscribe("watch", characteristic);
    expect(source.unsubscribeCharacteristic).toHaveBeenCalledWith("watch", characteristic);
  });
});
