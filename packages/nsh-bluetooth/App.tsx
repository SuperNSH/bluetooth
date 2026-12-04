import { mount, signal, Text, View } from "nsh";
import { Central, parseUuid, type DeviceId } from "nsh-bluetooth";
import { createMemoryBackend } from "nsh-bluetooth/memory";

const memory = createMemoryBackend();
const central = new Central(memory);
const status = signal("checking");
const found = signal("none");

async function scan(): Promise<void> {
  const stream = await central.scan({});
  memory.addScannedDevice({
    id: "watch-1" as DeviceId,
    name: "Watch",
    rssi: -42,
    advertisement: { serviceUuids: [parseUuid("180d")] },
  });
  for await (const result of stream) {
    found.set(`${result.id} ${result.rssi ?? ""}`);
    await stream.stop();
    break;
  }
}

void (async () => {
  try {
    status.set(`adapter ${await central.state()}`);
    await scan();
  } catch (error) {
    status.set(error instanceof Error ? error.message : String(error));
  }
})();

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text testID="title" class="text-foreground">nsh-bluetooth</Text>
      <Text testID="status" class="text-foreground">{status()}</Text>
      <Text testID="found" class="text-foreground">{found()}</Text>
    </View>
  );
}

mount(App);
