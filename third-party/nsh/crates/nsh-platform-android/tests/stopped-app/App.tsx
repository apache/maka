import { createMotion, host, List, mount, signal, Text, View } from "nsh";
import { Dialog, Input } from "nsh/base";
import { BackHandler } from "nsh/mobile";

/** The apps of `StoppedAppRegression`: one that leaves something behind, then `still`, where nothing moves. */
const page = (host.params as { page?: string } | undefined)?.page ?? "still";
const moving = page === "moving";

function Turning() {
  const turn = createMotion({
    enter: { keyframes: { rotate: [0, 360] }, duration: 900, easing: "linear", iterations: "infinite", ignoreReduceMotion: true },
  });
  return <View class="bg-red-500" style={{ width: 24, height: 24, ...turn.style }} />;
}

function Fading() {
  const fade = createMotion({
    enter: {
      keyframes: { opacity: [0.8, 0.1], scale: [0.9, 0.4], translateX: [10, 60] },
      duration: 700,
      iterations: "infinite",
      direction: "alternate",
      ignoreReduceMotion: true,
    },
  });
  return <View class="bg-blue-500" style={{ width: 24, height: 24, ...fade.style }} />;
}

function Answer(props: { n: number }) {
  return (
    <View class="rounded-lg bg-zinc-200 p-2">
      <Text>{`Answer ${props.n}`}</Text>
    </View>
  );
}

/** Sticky headers, and nothing that animates: only the list's own glide moves a view. */
function Glide() {
  const items = Array.from({ length: 3000 }, (_, i) => i);
  return (
    <List class="flex-1" each={items} keyExtractor={(n: number) => String(n)} stickyHeaderIndices={items.filter((n) => n % 5 === 0)}>
      {(n: () => number) => <View class={n() % 5 ? "p-3" : "bg-blue-500 p-2"}><Text>{`Row ${n()}`}</Text></View>}
    </List>
  );
}

function Listening() {
  BackHandler.on("press", () => true);
  BackHandler.on("progress", () => {});
  return <Text>Listening to the back button</Text>;
}

function Asking() {
  return <Dialog open><Input autoFocus onBlur={() => {}} style={{ width: 200, height: 40 }} /></Dialog>;
}

/** The field has the same id in the app that has the focus in it and in the one after, which listens for its blur. */
function Field() {
  return <Input autoFocus={page === "focused"} onBlur={() => {}} style={{ height: 40 }} />;
}

const rows = Array.from({ length: 40 }, (_, i) => i);
const shown = signal(true);

const pages: Record<string, () => JSX.Element> = { glide: Glide, listening: Listening, asking: Asking, focused: Field, field: Field };
const Page = pages[page];

mount(() =>
  Page ? (
    <View testID={page} class="flex-1 bg-white"><Page /></View>
  ) : (
    <View testID={page} class="flex-1 flex-row flex-wrap gap-1 bg-white">
      <If when={shown()}>{rows.map((n) => (moving ? n % 2 ? <Turning /> : <Fading /> : <Answer n={n} />))}</If>
    </View>
  ),
);
