import { mount, signal, Text, View } from "nsh";
import { Central } from "nsh-bluetooth";
import { NativeBluetooth } from "nsh-bluetooth/native";
import { rustBackend } from "nsh-bluetooth/rust";

const permissions = new NativeBluetooth();
const central = new Central(rustBackend());
const status = signal("Requesting Bluetooth permission");
const found = signal<string[]>([]);
const firstId = signal("");
const events = signal<string[]>([]);
const notification = signal("none");

async function run(): Promise<void> {
  try {
    const permission = await permissions.requestPermission();
    if (permission !== "granted") {
      status.set(`Permission ${permission}`);
      return;
    }
    status.set("Scanning");
    const stream = await central.scan({});
    const seen = new Set<string>();
    const collect = (async () => {
      for await (const result of stream) {
        if (seen.has(result.id)) continue;
        seen.add(result.id);
        found.set([...found(), `${result.name ?? "unnamed"} ${result.id}`]);
        if (firstId() === "") firstId.set(result.id);
      }
    })();
    await new Promise((resolve) => setTimeout(resolve, 3000));
    await stream.stop();
    await collect.catch(() => {});
    const id = firstId();
    if (id === "") {
      status.set("No devices found");
      return;
    }
    status.set("Connecting");
    const device = central.device(id);
    await device.connect();
    status.set("Connected");
    events.set([...events(), "connected"]);
    void (async () => {
      for await (const event of central.connectionEvents()) {
        events.set([...events(), `${event.type} ${event.id}`]);
      }
    })();
    const services = await device.discoverServices();
    const characteristic = services
      .flatMap((service) => service.characteristics)
      .find((candidate) => candidate.properties.notify === true || candidate.properties.indicate === true);
    if (characteristic !== undefined) {
      for await (const value of await device.subscribe(characteristic.uuid)) {
        notification.set(`${value.characteristic.uuid}: ${[...value.value].join(",")}`);
        break;
      }
    }
  } catch (error) {
    status.set(error instanceof Error ? error.message : String(error));
  }
}

void run();

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text testID="title" class="text-foreground">Bluetooth demo</Text>
      <Text testID="status" class="text-foreground">{status()}</Text>
      <Text testID="devices" class="text-foreground">{found().join("\n")}</Text>
      <Text testID="events" class="text-foreground">{events().join("\n")}</Text>
      <Text testID="notification" class="text-foreground">{notification()}</Text>
    </View>
  );
}

mount(App);
