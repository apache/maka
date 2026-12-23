// The browser domain of the API's test apps (docs/dev/compatibility.md):
// each case is a module of its own, shown alone when the script taps
// `id:case-<case>` (a one-point view over the corner, out of the layout);
// the steps after it are that case's.
import { type JSX, View, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import BaseAccessibilityHints from "./base-accessibility-hints";
import BaseComboboxDesktop from "./base-combobox-desktop";
import BaseContextMenuPressOutsideDesktop from "./base-context-menu-press-outside-desktop";
import BaseDropdownLooks from "./base-dropdown-looks";
import BaseHoverCardDesktop from "./base-hover-card-desktop";
import BaseMenuPressOutsideDesktop from "./base-menu-press-outside-desktop";
import BasePopupAnchorsDesktop from "./base-popup-anchors-desktop";
import BasePopupLooks from "./base-popup-looks";
import BasePopupsDesktop from "./base-popups-desktop";
import BaseSelectDesktop from "./base-select-desktop";
import BaseTooltipGracePeriodDesktop from "./base-tooltip-grace-period-desktop";
import PropsPlatformWeb from "./props-platform-web";
import PropsViewWebElement from "./props-view-web-element";
import PropsTextScaling from "./props-text-scaling";
import PropsMediaWebviewDesktop from "./props-media-webview-desktop";

import RuntimeIdentities from "./runtime-identities";

const cases: Record<string, () => JSX.Element> = {
  "base-accessibility-hints": BaseAccessibilityHints,
  "runtime-identities": RuntimeIdentities,
  "props-platform-web": PropsPlatformWeb,
  "props-view-web-element": PropsViewWebElement,
  "props-text-scaling": PropsTextScaling,
  "props-media-webview-desktop": PropsMediaWebviewDesktop,
  "base-popups-desktop": BasePopupsDesktop,
  "base-popup-looks": BasePopupLooks,
  "base-combobox-desktop": BaseComboboxDesktop,
  "base-select-desktop": BaseSelectDesktop,
  "base-dropdown-looks": BaseDropdownLooks,
  "base-hover-card-desktop": BaseHoverCardDesktop,
  "base-popup-anchors-desktop": BasePopupAnchorsDesktop,
  "base-tooltip-grace-period-desktop": BaseTooltipGracePeriodDesktop,
  "base-menu-press-outside-desktop": BaseMenuPressOutsideDesktop,
  "base-context-menu-press-outside-desktop": BaseContextMenuPressOutsideDesktop,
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
