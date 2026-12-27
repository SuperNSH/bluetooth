export { asBluetoothError, BluetoothError, bluetoothError, type BluetoothErrorCode } from "./errors";
export type { CentralBackend, ServerBackend } from "./backend";
export { unsupportedBackend } from "./backend";
export {
  Central,
  Device,
  platformCentral,
  type ConnectOptions,
  type ScanStream,
} from "./central";
export { Server, platformServer } from "./peripheral";
export {
  createMemoryBackend,
  createMemoryServerBackend,
  type CapturedValue,
  type FakeOp,
  type MemoryCentralBackend,
  type MemoryServerBackend,
  type RecordedWrite,
  type ServerOp,
} from "./memory";
export type {
  AdapterState,
  AdvertiseOptions,
  AdvertisementData,
  Characteristic,
  CharacteristicProperties,
  ConnectionEvent,
  Descriptor,
  DeviceFilter,
  DeviceId,
  DeviceInfo,
  GattRequest,
  GattRequestKind,
  RequestDeviceOptions,
  ScanFilter,
  ScanResult,
  Service,
  Uuid,
  ValueNotification,
  WriteType,
} from "./types";
export { parseUuid, scanFilterMatches } from "./types";

export { rustBackend } from "./rust";
