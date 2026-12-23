// The gallery's tooltip: a short text in the theme's bubble, the `tooltip`
// of the demos and of the shared components.
import { Text, View } from "nsh";
import { Tooltip } from "nsh/base";
import { tooltipLook, tooltipNote, tooltipText } from "./look/overlay";
import { createPresence, type PopupSide } from "./popup";
import { TERMINAL_COLUMN, terminal } from "./theme";

/**
 * A short text as an element's `tooltip`: a `Tooltip` of `nsh/base` in a
 * small bubble of the theme's `popover` tokens (`tooltipLook`) that comes in with `popIn`
 * from its side (`placement`, default above), with the keys of a
 * `shortcut` after the text. In the terminal the tooltip is a line of the
 * status line: the text and its keys, no bubble.
 */
export function Tip(props: { label: string; shortcut?: string; placement?: PopupSide; delay?: number }) {
  if (terminal) {
    return (
      <Tooltip delay={props.delay}>
        <View style={{ flexDirection: "row", gap: TERMINAL_COLUMN, paddingHorizontal: TERMINAL_COLUMN }}>
          <Text class="text-foreground">{props.label}</Text>
          <If when={props.shortcut}>
            <Text class="text-muted-foreground">{props.shortcut}</Text>
          </If>
        </View>
      </Tooltip>
    );
  }
  const presence = createPresence(props.placement ?? "top");
  return (
    <Tooltip placement={props.placement} delay={props.delay} onOpen={presence.show} onClose={presence.hide}>
      <View class={tooltipLook().class} style={presence.style}>
        <Text class={tooltipText}>{props.label}</Text>
        <If when={props.shortcut}>
          <Text class={tooltipNote} style={{ fontVariant: ["tabular-nums"] }}>
            {props.shortcut}
          </Text>
        </If>
      </View>
    </Tooltip>
  );
}
