import { expect, open, test } from "nsh/test";

test("the memory backend scans and lists a device", async () => {
  const app = await open("../App.tsx");
  await app.waitFor("text:/adapter on/");
  await app.waitFor("text:/watch-1/");
  expect(app.shows("text:/watch-1/")).toBe(true);
});
