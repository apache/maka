// The terminal domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import BaseSelectPlaceholder from "./base-select-placeholder";
import BaseTextViewLanguageLabel from "./base-text-view-language-label";
import ModDeviceTerminal from "./mod-device-terminal";
import StyleDeviceVariants from "./style-device-variants";

const cases: Record<string, () => JSX.Element> = {
  "base-select-placeholder": BaseSelectPlaceholder,
  "base-text-view-language-label": BaseTextViewLanguageLabel,
  "mod-device-terminal": ModDeviceTerminal,
  "style-device-variants": StyleDeviceVariants,
};
const shown = signal("");

mount(() => <Window id="main">{() => (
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
)}</Window>);
