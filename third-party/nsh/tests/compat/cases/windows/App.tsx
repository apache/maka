// The windows domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import Backdrop from "./backdrop";
import ImeView from "./ime-view";
import MenuBar from "./menu-bar";
import ModKeymapOverFocusedPointer from "./mod-keymap-over-focused-pointer";

const cases: Record<string, () => JSX.Element> = {
  "backdrop": Backdrop,
  "ime-view": ImeView,
  "menu-bar": MenuBar,
  "mod-keymap-over-focused-pointer": ModKeymapOverFocusedPointer,
};
const shown = signal("");

mount(() => (
  <>
    {() => {
      const Case = cases[shown()];
      return Case ? <Case /> : null;
    }}
    <View style={{ position: "absolute", left: 0, top: 0, flexDirection: "row" }}>
      {Object.keys(cases).map(name => (
        <View testID={`case-${name}`} style={{ width: 1, height: 1 }} onPress={() => shown.set(name)} />
      ))}
    </View>
  </>
));
