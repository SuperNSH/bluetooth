import { mount, platform, signal, Text, View } from "nsh";
import { Central, parseUuid } from "nsh-bluetooth";
import { NativeBluetooth } from "nsh-bluetooth/native";
import { rustBackend } from "nsh-bluetooth/rust";

const web = platform.os === "web";
const permissions = new NativeBluetooth();
const central = new Central(rustBackend());
const status = signal(web ? "Choose a device" : "Requesting Bluetooth permission");
const found = signal<string[]>([]);
const firstId = signal("");
const events = signal<string[]>([]);
const notification = signal("none");
let watching = false;

async function watchConnections(): Promise<void> {
  for await (const event of central.connectionEvents()) {
    events.set([...events(), `${event.type} ${event.id}`]);
  }
}

function report(error: unknown): void {
  status.set(error instanceof Error ? error.message : String(error));
}

async function connectTo(id: string): Promise<void> {
  status.set("Connecting");
  const device = central.device(id);
  await device.connect();
  status.set("Connected");
  events.set([...events(), "connected"]);
  if (!watching) {
    watching = true;
    void watchConnections();
  }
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
}

function choose(): void {
  status.set("Choosing a device");
  central
    .requestDevice({ optionalServices: [parseUuid("180d"), parseUuid("180f"), parseUuid("180a")] })
    .then(async (device) => {
      found.set([`${device.name ?? "unnamed"} ${device.id}`]);
      await connectTo(device.id);
    })
    .catch(report);
}

async function scanAndConnect(): Promise<void> {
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
    await connectTo(id);
  } catch (error) {
    report(error);
  }
}

if (!web) void scanAndConnect();

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text testID="title" class="text-foreground">Bluetooth demo</Text>
      <Text testID="status" class="text-foreground">{status()}</Text>
      {web && (
        <Text testID="choose" role="button" onPress={choose} class="rounded-(--radius) bg-muted px-3 py-2 text-foreground">
          Choose a device
        </Text>
      )}
      <Text testID="devices" class="text-foreground">{found().join("\n")}</Text>
      <Text testID="events" class="text-foreground">{events().join("\n")}</Text>
      <Text testID="notification" class="text-foreground">{notification()}</Text>
    </View>
  );
}

mount(App);
