// A case of the API's test suite (docs/dev/compatibility.md): static
// subtrees, which the compiler packs into templates (`nsh:rt`'s `template`
// and `clone`): each place that renders one makes an instance of its own,
// laid out, styled and shown as the same elements made prop by prop are,
// at first and when a branch shows it later.
import { Text, View, signal } from "nsh";

export default function CoreTemplates() {
  const shown = signal(false);
  return (
    <View testID="root" style={{ flex: 1, paddingTop: 64 }}>
      <View testID="packed" style={{ flexDirection: "row", padding: 8, gap: 4 }}>
        <View testID="dot" style={{ width: 20, height: 20, borderRadius: 10, backgroundColor: "#ff0000" }} />
        <Text testID="label">Packed once</Text>
      </View>
      <View testID="show" onPress={() => shown.set(true)} style={{ width: 40, height: 40 }} />
      <If when={shown()}>
        <View testID="later" style={{ width: 50, height: 30 }}>
          <Text>Made on demand</Text>
        </View>
      </If>
    </View>
  );
}
