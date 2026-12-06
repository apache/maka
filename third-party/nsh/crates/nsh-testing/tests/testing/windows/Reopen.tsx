// A controlled `<Window>` follows the value of `open`, not each run of the
// expression that gives it: "bump" re-runs every `open` below and none
// changes value, so each window stays the window it opened as (one `ref`)
// with the content it rendered (one mount), as other props re-running do.
// A window the user closed stays closed while `open` stays true, and opens
// again once the app follows (`onOpenChange`) and opens it.
import { computed, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const tick = signal(0);
const stillTrue = computed(() => tick() >= 0);
const keptOpen = signal(true);
const names = ["plain", "memo", "other", "kept"] as const;
type Name = (typeof names)[number];
const refs = { plain: signal(0), memo: signal(0), other: signal(0), kept: signal(0) };
const mounts = { plain: signal(0), memo: signal(0), other: signal(0), kept: signal(0) };
const counted = (counts: Record<Name, { (): number }>) => names.map((name) => `${name}=${counts[name]()}`).join(" ");

function Button(props: { id: string; label: string; onPress: () => void }) {
  return (
    <View testID={props.id} role="button" onPress={props.onPress} style={{ width: 120, height: 24 }}>
      <Text>{props.label}</Text>
    </View>
  );
}

function Content(props: { name: Name }) {
  mounts[props.name].update((n) => n + 1);
  return <Text>{`In ${props.name}`}</Text>;
}

function App() {
  const countRef = (name: Name) => () => refs[name].update((n) => n + 1);
  return (
    <>
      <Window id="main">
        <View style={{ flex: 1 }}>
          <Button id="bump" label="Bump" onPress={() => tick.update((n) => n + 1)} />
          <Button id="reopen" label="Reopen kept" onPress={() => keptOpen.set(true)} />
          <Text>{`refs: ${counted(refs)}`}</Text>
          <Text>{`mounts: ${counted(mounts)}`}</Text>
        </View>
      </Window>
      {/* A plain expression: it runs again on each bump and stays true. */}
      <Window id="plain" kind="panel" open={tick() >= 0} ref={countRef("plain")}>
        <Content name="plain" />
      </Window>
      {/* The same through computed(). */}
      <Window id="memo" kind="panel" open={stillTrue()} ref={countRef("memo")}>
        <Content name="memo" />
      </Window>
      {/* Other props re-running, to new values. */}
      <Window
        id="other"
        kind="panel"
        open
        title={`t${tick()}`}
        defaultSize={{ width: 100 + tick(), height: 100 }}
        defaultPosition={{ x: 100 + tick(), y: 100 }}
        ref={countRef("other")}
      >
        <Content name="other" />
      </Window>
      {/* Followed by the app when the user closes it. */}
      <Window
        id="kept"
        kind="panel"
        open={keptOpen() && tick() >= 0}
        onOpenChange={({ open }) => keptOpen.set(open)}
        ref={countRef("kept")}
      >
        <Content name="kept" />
      </Window>
    </>
  );
}

mount(App);
