import { Input, TextView } from "nsh/base";
import { mount, Scroll, signal, Text, View } from "nsh";

const filler = "A long paragraph that fills the space before the next link. ".repeat(40);

/** Views and texts with links, whose presses and focus moves are logged. "notes" goes once it is pressed twice. */
function App() {
  const pressed = signal("");
  const focused = signal("");
  const gone = signal(false);
  const far = signal("");
  const focus = (name: string) => ({
    onFocus: () => focused.set(`${focused()} +${name}`),
    onBlur: () => focused.set(`${focused()} -${name}`),
  });
  const link = (name: string) => ({
    onPress: () => {
      pressed.set(`${pressed()} ${name}`);
      if (pressed().endsWith(" notes notes")) gone.set(true);
    },
    ...focus(name),
  });
  return (
    <View style={{ flex: 1, padding: 16, paddingTop: 64, gap: 8, backgroundColor: "#ffffff" }}>
      <Text testID="pressed">{`pressed:${pressed()}`}</Text>
      <Text testID="focused">{`focused:${focused()}`}</Text>
      <View {...link("before")}>
        <Text>Before</Text>
      </View>
      <Text testID="text" style={{ fontSize: 17 }}>
        Read the{" "}
        <Text {...link("outer")} className="focus:font-bold">
          outer <Text {...link("inner")}>inner</Text>
        </Text>
        {" or "}
        <Text {...link("off")} focusable={false}>
          off
        </Text>
        {gone() ? "" : <Text {...link("notes")}>notes</Text>}.
      </Text>
      <Text testID="cut" style={{ numberOfLines: 1 }}>
        One line only, so that what follows is cut away and nobody sees it: <Text {...link("cut")}>cut</Text>
      </Text>
      <TextView
        markdown="Or ask for [help](https://example.com/help)."
        links="report"
        onLinkPress={() => pressed.set(`${pressed()} help`)}
      />
      <View testID="after" {...link("after")}>
        <Text>After</Text>
      </View>
      <Text>
        <Text {...link("one")}>one</Text> and{" "}
        <Text {...link("two")}>two</Text>
        <View style={{ width: 80, height: 32 }}>
          <Input testID="input" {...focus("input")} />
        </View>
      </Text>
      <View testID="row" style={{ height: 40 }} {...link("row")}>
        <Input testID="field" {...focus("field")} />
      </View>
      <Scroll testID="scroll" style={{ height: 160 }} onScroll={(e) => far.set(e.offset.y > 100 ? "scrolled" : "")}>
        <Text>
          {filler}
          <Text {...link("far")}>far link</Text>
          {filler}
        </Text>
      </Scroll>
      <Text>{`far:${far()}`}</Text>
    </View>
  );
}

mount(App);
