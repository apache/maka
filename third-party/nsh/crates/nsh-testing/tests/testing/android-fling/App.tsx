import { List, mount, Scroll, signal, Text, View } from "nsh";
import type { ScrollEvent } from "nsh";

const cases = ["Grow", "Shrink", "Late", "Horizontal", "Bounce", "Anchor"] as const;
type Case = typeof cases[number];
const rows = Array.from({ length: 55 }, (_, i) => i);
const added = Array.from({ length: 15 }, (_, i) => 55 + i);
const prepended = [-5, -4, -3, -2, -1];
const size = 44;

function Trial(props: { mode: Case }) {
  const mode = props.mode; // A keyed trial starts fresh for each selected mode.
  const changed = signal(false);
  const summary = signal("Ready");
  const horizontal = mode === "Horizontal";
  const shrink = mode === "Shrink";
  let started = false;
  let ends = 0;
  let beforeEnd = 0;
  let position = 0;
  let height = 0;
  let initial = 0;
  let layoutExtent = 0;
  let viewport = 0;
  let high = 0;
  let released = 0;
  let reverse = 0;
  let anchorOffset = 0;
  let lastPosition = 0;
  const trace: number[][] = [];
  let measuredChange = false;
  let samples = 0;
  const change = () => changed.set(true);
  const start = () => {
    if (started) return;
    released = position;
    started = true;
    initial = height;
    high = lastPosition = position;
    if (mode !== "Late") change();
  };
  const end = () => {
    if (!started) return;
    if (++ends === 1) {
      beforeEnd = position;
      if (mode === "Late") setTimeout(change, 40);
    }
  };
  const scroll = (event: ScrollEvent) => {
    position = horizontal ? event.offset.x : event.offset.y;
    height = horizontal ? event.contentSize.width : event.contentSize.height;
    viewport = horizontal ? event.size.width : event.size.height;
    if (!started) return;
    samples++;
    high = Math.max(high, position);
    reverse = Math.max(reverse, high - position);
    if (mode === "Anchor" && height > initial + 4) {
      // The new extent and the anchor correction can arrive in different
      // frames. The slow fling's ordinary steps are much smaller than five rows.
      anchorOffset = Math.max(anchorOffset, position - lastPosition);
    }
    lastPosition = position;
    if (mode === "Anchor") trace.push([position, height]);
    measuredChange ||= Math.abs(height - initial) > 4;
  };
  const dump = () => {
    console.log(`FLING_BOUNDS ${JSON.stringify({mode, initial, height, viewport, position, released, beforeEnd, high, reverse, ends, samples, measuredChange, layoutExtent, anchorOffset, trace})}`);
    summary.set(`End ${Math.round(position)} / reverse ${Math.round(reverse)}`);
  };
  const cell = (row: () => number) => <View style={{
    width: horizontal ? size : undefined, height: horizontal ? 140 : size,
    backgroundColor: row() % 2 ? "#dae4f8" : "#eef3fa", justifyContent: "center",
  }}><Text style={{color: "#243349"}}>{`Row ${row()}`}</Text></View>;
  return <View style={{flex: 1}}>
    <Text onPress={dump} style={{height: 48, color: "white"}}>{`Report ${mode}: ${summary()}`}</Text>
    <If when={mode === "Anchor"} else={
      <Scroll style={{flex: 1}} horizontal={horizontal} bounces={mode === "Bounce"}
        contentOffset={horizontal ? {x: 1250} : {y: shrink ? 650 : 760}}
        onMomentumStart={start} onMomentumEnd={end} onScroll={scroll}>
        <View style={{flexDirection: horizontal ? "row" : "column"}}
          onLayout={({bounds}) => { layoutExtent = horizontal ? bounds.size.width : bounds.size.height; }}>
          <Each of={rows}>{cell}</Each>
          <If when={shrink ? !changed() : changed()}><Each of={added}>{cell}</Each></If>
        </View>
      </Scroll>
    }>
      <List style={{flex: 1}} each={changed() ? [...prepended, ...rows] : rows}
        keyExtractor={String} estimatedItemSize={size} initialScrollIndex={16} bounces={false}
        onMomentumStart={start} onMomentumEnd={end} onScroll={scroll}>
        {cell}
      </List>
    </If>
  </View>;
}

function App() {
  const mode = signal<Case>("Grow");
  return <View style={{flex: 1, paddingTop: 38, paddingBottom: 16, backgroundColor: "#223049"}}>
    <View style={{height: 42, flexDirection: "row"}}>
      <Each of={cases}>{(name) => <Text onPress={() => mode.set(name())}
        style={{flex: 1, color: "white", fontSize: 12}}>{name()}</Text>}</Each>
    </View>
    <Each of={[mode()]} key={String}>{(name) => <Trial mode={name()} />}</Each>
  </View>;
}

mount(App);
