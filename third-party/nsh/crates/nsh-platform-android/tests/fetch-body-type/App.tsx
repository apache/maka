import { mount, signal, Text, View } from "nsh";

// `run.py`'s server, through `adb reverse`: answers with the Content-Type it was sent.
const SERVER = "http://127.0.0.1:8934/";
const seen = signal("");

const type = async (body: BodyInit, headers?: Record<string, string>) =>
  (await fetch(SERVER, { method: "POST", body, headers, duplex: "half" })).text();
const stream = () =>
  new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(new Uint8Array([1, 2]));
      controller.close();
    },
  });

(async () => {
  const bytes = await type(new Uint8Array([1, 2]));
  const streamed = await type(stream());
  const text = await type("hi");
  const named = await type(new Uint8Array([1, 2]), { "content-type": "application/x-protobuf" });
  seen.set([bytes, streamed, text, named].join(" | "));
})();

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text>{seen()}</Text>
  </View>
));
