// Focused nodes the app keeps, moved from one parent to another in one update
// or taken out.
import { LayoutAnimation, mount, signal, Text, View, type ViewRef } from "nsh";
import { Input } from "nsh/base";
import { Window } from "nsh/desktop";

type Focusable = { focus(): void; blur(): void };

function App() {
  const log = signal<string[]>([]);
  const add = (s: string) => log.update((l) => [...l, s]);
  const refs: Record<string, Focusable | undefined> = {};
  const heard = { onFocus: () => add("focus"), onBlur: () => add("blur") };
  // One node each, never made again.
  const view = (
    <View focusable ref={(n: ViewRef) => (refs.view = n)} {...heard} style={{ height: 24 }}>
      <Text>view</Text>
    </View>
  );
  const field = <Input ref={(n) => (refs.field = n ?? undefined)} {...heard} style={{ height: 24 }} />;
  const button = (
    <View focusable ref={(n: ViewRef) => (refs.inner = n)} {...heard} style={{ height: 24 }}>
      <Text>inner</Text>
    </View>
  );
  const shown = signal(true);
  const inner = <View style={{ height: 24 }}>{() => (shown() ? button : null)}</View>;
  const nodes = { view, field, inner };
  type Name = keyof typeof nodes;
  const places = { view: signal("a"), field: signal("a"), inner: signal("a") };
  const names = Object.keys(nodes) as Name[];

  // Focuses it, then takes each step, noting what is heard in between.
  const run = (name: Name, ...to: string[]) => {
    refs[name]!.focus();
    const steps = to.map((place) => () => {
      add(`[${place}]`);
      if (place === "blur") refs[name]!.blur();
      else if (place === "fade") {
        // The button fades out of a view that moves.
        LayoutAnimation.configureNext(LayoutAnimation.Presets.easeInEaseOut);
        shown.set(false);
        places.inner.set("a");
      } else places[name].set(place);
    });
    steps.push(() => {
      add("done");
      shown.set(true);
    });
    steps.forEach((step, n) => setTimeout(step, 200 * (n + 1)));
  };

  return (
    <View style={{ flex: 1, padding: 20, gap: 4 }}>
      {["a", "b"].map((at) => (
        <View style={{ height: 80 }}>
          {names.map((name) => (
            <View style={{ height: 24 }}>{() => (places[name]() === at ? nodes[name] : null)}</View>
          ))}
        </View>
      ))}
      {names.map((name) => (
        <View style={{ flexDirection: "row", gap: 8 }}>
          <View testID={`${name}-b`} onPress={() => run(name, "b", "blur")}>
            <Text>to b</Text>
          </View>
          <View testID={`${name}-a`} onPress={() => run(name, "a", "blur")}>
            <Text>to a</Text>
          </View>
          <View testID={`${name}-out`} onPress={() => run(name, "out", "blur")}>
            <Text>out</Text>
          </View>
        </View>
      ))}
      <View testID="inner-fade" onPress={() => run("inner", "fade", "blur")}>
        <Text>fade</Text>
      </View>
      <View testID="clear" onPress={() => log.set([])}>
        <Text>clear</Text>
      </View>
      <Text testID="log">{`log: ${log().join(" ")}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
