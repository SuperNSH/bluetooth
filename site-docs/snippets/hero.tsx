import { Central } from "nsh-bluetooth";
import { rustBackend } from "nsh-bluetooth/rust";

const central = new Central(rustBackend());

export async function findFirstDevice(): Promise<string | undefined> {
  const stream = await central.scan({});
  for await (const result of stream) {
    await stream.stop();
    return result.id;
  }
  return undefined;
}
