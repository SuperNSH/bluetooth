import type { ServerBackend } from "./backend";
import { unsupportedBackend } from "./backend";
import { bluetoothError } from "./errors";
import { cloneService, parseUuid } from "./types";
import type { AdvertiseOptions, GattRequest, Service } from "./types";

export class Server {
  private readonly backend: ServerBackend;
  private advertising = false;

  constructor(backend: ServerBackend) {
    this.backend = backend;
  }

  async addService(service: Service): Promise<void> {
    parseUuid(service.uuid);
    for (const uuid of service.includedServices) parseUuid(uuid);
    for (const characteristic of service.characteristics) {
      parseUuid(characteristic.uuid);
      for (const descriptor of characteristic.descriptors) parseUuid(descriptor.uuid);
    }
    await this.backend.addService(cloneService(service));
  }

  async removeService(uuid: string): Promise<void> {
    await this.backend.removeService(parseUuid(uuid));
  }

  async advertise(options: AdvertiseOptions): Promise<void> {
    if (this.advertising) throw bluetoothError("ERR_BLUETOOTH_IN_PROGRESS");
    this.advertising = true;
    try {
      for (const uuid of options.serviceUuids) parseUuid(uuid);
      await this.backend.startAdvertising({ localName: options.localName, serviceUuids: [...options.serviceUuids] });
    } catch (error) {
      this.advertising = false;
      throw error;
    }
  }

  async stopAdvertising(): Promise<void> {
    await this.backend.stopAdvertising();
    this.advertising = false;
  }

  async isAdvertising(): Promise<boolean> {
    return this.advertising;
  }

  async setCharacteristicValue(serviceUuid: string, characteristicUuid: string, value: Uint8Array): Promise<void> {
    await this.backend.setCharacteristicValue(parseUuid(serviceUuid), parseUuid(characteristicUuid), value);
  }

  async notify(serviceUuid: string, characteristicUuid: string, value: Uint8Array): Promise<void> {
    await this.backend.notify(parseUuid(serviceUuid), parseUuid(characteristicUuid), value);
  }

  requests(): AsyncIterable<GattRequest> {
    return this.backend.requests();
  }
}

export function platformServer(backend?: ServerBackend): Server {
  return new Server(backend ?? unsupportedBackend);
}
