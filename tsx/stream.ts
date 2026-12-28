import type { BluetoothError } from "./errors";

const CAPACITY = 32;

function done<T>(): IteratorResult<T> {
  return { value: undefined, done: true };
}

export class Broadcast<T> {
  private readonly ring: Array<T | undefined> = new Array<T | undefined>(CAPACITY);
  private sent = 0;
  private closed = false;
  private failure: BluetoothError | undefined;
  private waiters: Array<() => void> = [];

  send(value: T): void {
    if (this.closed) return;
    this.ring[this.sent % CAPACITY] = value;
    this.sent += 1;
    this.wake();
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.wake();
  }

  fail(error: BluetoothError): void {
    if (this.closed) return;
    this.failure = error;
    this.close();
  }

  private wake(): void {
    const waiters = this.waiters;
    this.waiters = [];
    for (const wake of waiters) wake();
  }

  subscribe(): AsyncIterable<T> {
    const feed = this;
    let cursor = feed.sent;
    let finished = false;
    let parked: (() => void) | null = null;
    return {
      [Symbol.asyncIterator]: () => ({
        async next(): Promise<IteratorResult<T>> {
          for (;;) {
            if (finished) return done();
            if (cursor < feed.sent) {
              if (cursor < feed.sent - CAPACITY) cursor = feed.sent - CAPACITY;
              const value = feed.ring[cursor % CAPACITY] as T;
              cursor += 1;
              return { value, done: false };
            }
            if (feed.closed) {
              finished = true;
              if (feed.failure !== undefined) throw feed.failure;
              return done();
            }
            await new Promise<void>((resolve) => {
              parked = resolve;
              feed.waiters.push(resolve);
            });
            parked = null;
          }
        },
        async return(): Promise<IteratorResult<T>> {
          finished = true;
          parked?.();
          return done();
        },
      }),
    };
  }
}

export function failingStream<T>(error: BluetoothError): AsyncIterable<T> {
  return {
    [Symbol.asyncIterator]: () => ({
      next: (): Promise<IteratorResult<T>> => Promise.reject(error),
    }),
  };
}
