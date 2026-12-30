---
title: Scan List Screen
summary: A screen that scans for a few seconds and lists nearby devices.
---

## Complete screen

Press the button to scan. The scan stops after five seconds. Scanning is available on native platforms only; on the web use the device chooser shown in [Scan and Connect](/bluetooth/latest/docs/guides/scan-and-connect/).

```tsx
import { mount, signal, Text, View } from "nsh";
import { asBluetoothError, Central } from "nsh-bluetooth";
import { rustBackend } from "nsh-bluetooth/rust";

const central = new Central(rustBackend());
const devices = signal<string[]>([]);
const status = signal("Ready");

async function scan(): Promise<void> {
  try {
    status.set("Scanning");
    const stream = await central.scan({});
    setTimeout(() => void stream.stop(), 5000);
    const seen = new Set<string>();
    for await (const result of stream) {
      if (seen.has(result.id)) continue;
      seen.add(result.id);
      devices.set([...devices(), result.name ?? result.id]);
    }
    status.set("Done");
  } catch (error) {
    status.set(asBluetoothError(error).code);
  }
}

function App() {
  return (
    <View class="flex-1 gap-3 p-4">
      <Text class="text-foreground">{status()}</Text>
      <Text class="text-foreground">{devices().join("\n")}</Text>
      <Text role="button" onPress={scan}>Scan</Text>
    </View>
  );
}

mount(App);
```

The repository has a fuller [TSX demo](https://github.com/SuperNSH/bluetooth/blob/master/examples/demo/App.tsx) and a [Rust app](https://github.com/SuperNSH/bluetooth/blob/master/examples/rust-app/src/lib.rs).
