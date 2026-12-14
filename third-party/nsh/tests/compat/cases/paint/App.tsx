// The paint domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import PaintBorders from "./paint-borders";
import PaintClipPath from "./paint-clip-path";
import PaintCurrentColor from "./paint-current-color";
import PaintEffects from "./paint-effects";
import PaintImageRendering from "./paint-image-rendering";
import PaintInlineAlign from "./paint-inline-align";
import PaintMisc from "./paint-misc";
import PaintMotion from "./paint-motion";
import PaintObjectPosition from "./paint-object-position";
import PaintShadows from "./paint-shadows";
import PaintTailwind from "./paint-tailwind";
import PaintText from "./paint-text";
import PaintTextIndent from "./paint-text-indent";
import StateStyles from "./state-styles";
import StateChecked from "./state-checked";
import StateIndeterminate from "./state-indeterminate";
import StateExpanded from "./state-expanded";
import StatePressed from "./state-pressed";
import StateFocusVisible from "./state-focus-visible";
import StateFocusWithin from "./state-focus-within";

const cases: Record<string, () => JSX.Element> = {
  "paint-borders": PaintBorders,
  "paint-clip-path": PaintClipPath,
  "paint-current-color": PaintCurrentColor,
  "paint-effects": PaintEffects,
  "paint-image-rendering": PaintImageRendering,
  "paint-misc": PaintMisc,
  "paint-motion": PaintMotion,
  "paint-object-position": PaintObjectPosition,
  "paint-shadows": PaintShadows,
  "paint-text": PaintText,
  "paint-text-indent": PaintTextIndent,
  "paint-tailwind": PaintTailwind,
  "state-styles": StateStyles,
  "state-checked": StateChecked,
  "state-indeterminate": StateIndeterminate,
  "state-expanded": StateExpanded,
  "state-pressed": StatePressed,
  "state-focus-visible": StateFocusVisible,
  "state-focus-within": StateFocusWithin,
  "paint-inline-align": PaintInlineAlign,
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
