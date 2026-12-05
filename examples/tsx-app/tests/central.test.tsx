import { expect, test } from "nsh/test";
import { Central, parseUuid, type DeviceId } from "nsh-bluetooth";
import { createMemoryBackend } from "nsh-bluetooth/memory";

test("adapter state reflects the memory backend", async () => {
  const memory = createMemoryBackend();
  const central = new Central(memory);
  expect(await central.state()).toBe("on");
  memory.setAdapterState("poweredOff");
  expect(await central.state()).toBe("poweredOff");
});

test("scan yields matching devices and stops cleanly", async () => {
  const memory = createMemoryBackend();
  const central = new Central(memory);
  const stream = await central.scan({ serviceUuids: [parseUuid("180d")] });
  memory.addScannedDevice({
    id: "band-1" as DeviceId,
    name: "Band",
    rssi: -50,
    advertisement: { serviceUuids: [parseUuid("180d")] },
  });
  let seen = "";
  for await (const result of stream) {
    seen = result.id;
    await stream.stop();
    break;
  }
  expect(seen).toBe("band-1");
});
