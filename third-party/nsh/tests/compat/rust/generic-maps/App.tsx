import { mount, signal, Text, View } from "nsh";
import { Maps } from "app/native";

const counts = Maps.countItems({
  b: ["x", "y"],
  a: ["z"],
  "10": ["p"],
  "2": ["q"],
});
const countsText = `${Object.keys(counts).join(",")}|a=${counts.a},b=${counts.b}`;

const encoded = Maps.encodeGroups({
  hello: ["a", "b"],
  empty: [],
});
const bytesText = `${encoded.hello instanceof Uint8Array}:${Array.from(encoded.hello).join(",")}:${encoded.empty.length}`;

const errorText = signal("");

function triggerError() {
  try {
    // @ts-expect-error runtime check for invalid map value element
    Maps.countItems({ bad: [123] });
    errorText.set("unexpected-ok");
  } catch (e) {
    errorText.set(String(e));
  }
}

mount(() => (
  <View class="flex-1 items-center justify-center gap-4">
    <Text>Counts {countsText}</Text>
    <Text>Bytes {bytesText}</Text>
    <View testID="check-error" class="px-4 py-2" onPress={triggerError}>
      <Text>Check error</Text>
    </View>
    <Text>{errorText()}</Text>
  </View>
));
