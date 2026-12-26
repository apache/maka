import { mount, signal, Text, View } from "nsh";

// `run.py`'s server, through `adb reverse`.
const SERVER = "http://127.0.0.1:8935";
const seen = signal("");

const text = async (path: string, init?: RequestInit) => (await fetch(SERVER + path, init)).text();

(async () => {
  const checks: string[] = [];
  // The engine follows these, as the app declares capabilities.
  for (let i = 0; i < 20; i++) await text("/moved");
  for (let i = 0; i < 20; i++) await text("/moved-chunked");
  await text("/moved", { method: "POST", body: "hi" });
  checks.push(`connections ${await text("/connections")}`);

  // Its body never comes: followed all the same.
  const start = performance.now();
  const stalled = await text("/stalled");
  checks.push(`stalled ${stalled} ${performance.now() - start < 3000 ? "soon" : "late"}`);

  // The app reads the redirect itself, however long its body is.
  for (const path of ["/moved", "/moved-chunked", "/moved-long"]) {
    const response = await fetch(SERVER + path, { redirect: "manual" });
    const body = await response.text();
    checks.push(`${response.status} ${body.length} ${/^m*$/.test(body)}`);
  }
  seen.set(checks.join(" | "));
})().catch((error) => seen.set(String(error)));

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text>{seen()}</Text>
  </View>
));
