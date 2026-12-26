// The macos domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import BaseDataTableKeyboard from "./base-data-table-keyboard";
import BaseDialogFocus from "./base-dialog-focus";
import BaseDock from "./base-dock";
import BaseSelectCover from "./base-select-cover";
import BaseSheetFocus from "./base-sheet-focus";
import BaseSliderFocus from "./base-slider-focus";
import BaseSplitViewWidths from "./base-split-view-widths";
import ModAccessDenied from "./mod-access-denied";
import ModKeymapPass from "./mod-keymap-pass";
import ModKeymapFocus from "./mod-keymap-focus";
import ModKeymapForFocus from "./mod-keymap-for-focus";
import ModKeymapOverFocused from "./mod-keymap-over-focused";
import DesktopProps from "./desktop-props";
import ModStandardSystem from "./mod-standard-system";
import ModStandardFiles from "./mod-standard-files";
import ViewDragAndDrop from "./view-drag-and-drop";
import WebSendInput from "./web-send-input";
import MaterialComposition from "./material-composition";
import ApplicationRefused from "./application-refused";

const cases: Record<string, () => JSX.Element> = {
  "base-dock": BaseDock,
  "base-select-cover": BaseSelectCover,
  "base-data-table-keyboard": BaseDataTableKeyboard,
  "base-dialog-focus": BaseDialogFocus,
  "base-sheet-focus": BaseSheetFocus,
  "base-slider-focus": BaseSliderFocus,
  "base-split-view-widths": BaseSplitViewWidths,
  "desktop-props": DesktopProps,
  "view-drag-and-drop": ViewDragAndDrop,
  "mod-standard-system": ModStandardSystem,
  "mod-standard-files": ModStandardFiles,
  "mod-access-denied": ModAccessDenied,
  "mod-keymap-pass": ModKeymapPass,
  "mod-keymap-focus": ModKeymapFocus,
  "mod-keymap-for-focus": ModKeymapForFocus,
  "mod-keymap-over-focused": ModKeymapOverFocused,
  "web-send-input": WebSendInput,
  "material-composition": MaterialComposition,
  "application-refused": ApplicationRefused,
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
