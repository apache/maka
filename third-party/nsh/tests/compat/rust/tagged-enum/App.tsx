import { mount, signal, Text, View } from "nsh";
import { Changes } from "app/native";

const echoed = Changes.echo({ kind: "edit", id: 7 });
const updateText = `${echoed.kind}:${echoed.kind === "update" ? `${echoed.id}:${"note" in echoed}:${echoed.version}` : ""}`;
const resetText = Changes.describe(Changes.echo({ kind: "reset" }));
const cellInt = Changes.echoCell({ type: "int", value: 42 });
const cellRange = Changes.echoCell({ type: "range", value: [1, 9] });
const cellText = `${cellInt.type === "int" ? cellInt.value : "?"}:${cellRange.type === "range" ? cellRange.value.join("-") : "?"}`;
const errorText = signal("");

function triggerError() {
  try {
    // @ts-expect-error runtime check for unknown field under exact
    Changes.echo({ kind: "reset", extra: 1 });
    errorText.set("unexpected-ok");
  } catch (e) {
    errorText.set(String(e));
  }
}

mount(() => (
  <View class="flex-1 items-center justify-center gap-4">
    <Text>Update {updateText}</Text>
    <Text>Reset {resetText}</Text>
    <Text>Cell {cellText}</Text>
    <View testID="check-error" class="px-4 py-2" onPress={triggerError}>
      <Text>Check error</Text>
    </View>
    <Text>{errorText()}</Text>
  </View>
));
