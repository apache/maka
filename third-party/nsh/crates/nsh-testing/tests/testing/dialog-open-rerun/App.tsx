import { mount, signal, Text, View } from "nsh";
import { Dialog } from "nsh/base";

// A dialog follows the value of `open`, not each run of the expression that
// gives it: "next" changes the tab, so `open={tab() !== null}` runs again
// and stays true. The dialog stays the dialog it opened as, with the content
// it built (one mount); a new one would be dismissed and presented again.
const tab = signal<"a" | "b" | null>(null);
const mounts = signal(0);

function Content() {
  mounts.update((n) => n + 1);
  return <Text>{`Tab ${tab()}`}</Text>;
}

function Button(props: { id: string; label: string; onPress: () => void }) {
  return (
    <View testID={props.id} role="button" onPress={props.onPress} style={{ width: 120, height: 24 }}>
      <Text>{props.label}</Text>
    </View>
  );
}

mount(() => (
  <View style={{ flex: 1 }}>
    <Button id="open" label="Open" onPress={() => tab.set("a")} />
    <Text>{`mounts:${mounts()}`}</Text>
    <Dialog open={tab() !== null} onOpenChange={({ open }) => { if (!open) tab.set(null); }}>
      <View>
        <Button id="next" label="Next" onPress={() => tab.set(tab() === "a" ? "b" : "a")} />
        <Content />
      </View>
    </Dialog>
  </View>
));
