import { keymap, mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

function App() {
  const history = signal<number[]>([]);
  const active = signal(false);
  const animate = () => active.set(!active());
  const record = (clicks: number) => history.set([...history(), clicks]);
  keymap.bind("mod+k", animate);

  const target = (id: string, animated = false) => (
    <View
      testID={id}
      style={{ width: 120, height: 40 }}
      onPress={(e) => {
        record(e.clickCount);
        if (animated) animate();
      }}
    />
  );
  return (
    <>
      <Window id="main">
        {target("plain")}
        {target("animated", true)}
        <View style={{
          width: 40, height: 40, backgroundColor: active() ? "#fff" : "#000",
          transitionProperty: "background-color", transitionDuration: 850,
        }} />
        <Text>{`Clicks: ${history().join(",")}`}</Text>
      </Window>
      <Window id="second">{target("other-window")}</Window>
    </>
  );
}

mount(App);
