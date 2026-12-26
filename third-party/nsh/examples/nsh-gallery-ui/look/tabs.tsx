// What tab strips and segmented controls look like, shared by the gallery's
// `Segmented`, its Tabs demo and the website's demos (through `demo.ts`):
// a sunk track whose selected segment is a flat thumb on it, the same as a
// strip across its row, and an underlined strip whose line travels to the selected tab.
import type { TextStyle, ViewStyle } from "nsh";
import { platform, Text, View } from "nsh";
import { Icon, type IconName } from "../icons";
import { colors, finish, focusRing, follow, hovered, motion, radius, terminal } from "../theme";
import { dropEasing } from "./press";
import { controlSize } from "./surface";

const pointer = platform.desktop;

/** A value, or a function reading it where the look is applied (a signal). */
type Live<T> = T | (() => T);

const read = <T,>(v: Live<T> | undefined): T | undefined => (typeof v === "function" ? (v as () => T)() : v);

/** The state of one tab or segment, read where the look is applied. */
export interface TabState {
  selected: Live<boolean | undefined>;
  disabled?: Live<boolean | undefined>;
}

/** The props a tab's or segment's look gives it (a `Tab`, a `Radio`). */
export interface TabLook {
  /** `group`: under the pointer the label inside brightens. */
  readonly class: string;
  readonly style: ViewStyle;
  readonly hoverStyle?: ViewStyle | undefined;
  readonly activeStyle?: ViewStyle;
  readonly focusVisibleStyle: ViewStyle;
  readonly disabledStyle: ViewStyle;
}

/** Under the pointer, a tab that is neither selected (its thumb shows) nor disabled. */
const hoverOf = (state: TabState) => (read(state.selected) || read(state.disabled) ? undefined : hovered());

/** The class of a strip's `Tabs`: the group its thumb takes a press from. */
const stripClass = "group/strip";

/** The thumb while its strip is pressed: a drop of water, a little larger all round. */
const thumbDrop = `${dropEasing} group-active/strip:scale-x-[1.05] group-active/strip:scale-y-[1.14] group-active/strip:opacity-85`;

/** The label of a tab or segment: muted, the text's color once selected or under the pointer. */
const labelClass = (selected: boolean) =>
  selected ? "text-foreground" : "text-muted-foreground group-hover:text-foreground transition-colors duration-150 motion-reduce:transition-none";

/** A segmented control's size: 24 / 30 points with a pointer, 32 / 36 on a touch screen. */
export type SegmentedSize = "small" | "regular";

/** Options of `segmentedLook`. */
export interface SegmentedLookOptions {
  /** Default `regular`. */
  size?: SegmentedSize;
  /** Span the row, the segments sharing it equally (always on a touch screen). */
  fill?: boolean;
}

/**
 * A segmented control's look: a sunk track without an edge (`colors.well`, `style`, on `Tabs` or a
 * `RadioGroup`) as wide as its labels with a pointer (30 points high,
 * 12-point labels, thumb and track round at their ends), spanning the
 * row on a touch screen or with `fill`; the selected segment's thumb,
 * flat, in one crisp edge (`finish.thumb`), as `Tabs`' traveling `indicatorStyle` or as
 * a `Radio`'s `checkedStyle` (`thumbStyle`); each segment's props
 * (`segment(state)`: the focus ring, dimmed while disabled) and its
 * label's (`label(selected)`, brighter under the pointer, `count`).
 */
export function segmentedLook(o?: SegmentedLookOptions) {
  const small = o?.size === "small";
  const spread = !pointer || !!o?.fill;
  // The track's padding: the thumb sits inside it.
  const inset = 2;
  // Small is as tall as a small button with a pointer (24), so the two sit level in a row.
  const height = pointer ? (small ? 24 : 30) : small ? 32 : 36;
  const corner = (height - 2 * inset) / 2;
  const thumb = (): ViewStyle => ({ borderRadius: corner, borderCurve: "continuous", borderWidth: 1, ...finish.thumb });
  return {
    class: stripClass,
    indicatorClass: thumbDrop,
    get style(): ViewStyle {
      return {
        height,
        flexDirection: "row",
        alignSelf: spread ? "stretch" : "flex-start",
        padding: inset,
        gap: inset,
        borderRadius: corner + inset,
        borderCurve: "continuous",
        backgroundColor: colors.well,
      };
    },
    /** The thumb as `Tabs`' indicator, which the core springs to the selected tab. */
    get indicatorStyle(): ViewStyle {
      return { top: inset, bottom: inset, ...thumb() };
    },
    /** The thumb on the selected segment itself (a `Radio`'s `checkedStyle`). */
    get thumbStyle(): ViewStyle {
      return thumb();
    },
    segment(_state: TabState): TabLook {
      return {
        class: "group",
        // A clear edge the thumb's takes over, so a checked segment keeps its size.
        style: {
          ...(spread ? { flex: 1, paddingHorizontal: 7 } : { paddingHorizontal: 9 }),
          borderRadius: corner,
          borderCurve: "continuous",
          borderWidth: 1,
          borderColor: "transparent",
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
          gap: 5,
        },
        get focusVisibleStyle() {
          return focusRing();
        },
        disabledStyle: { opacity: 0.5 },
      };
    },
    /** The label's props (spread on its `Text`). */
    label(selected: Live<boolean | undefined>) {
      return {
        get class(): string {
          return labelClass(!!read(selected));
        },
        style: { numberOfLines: 1, fontSize: pointer ? 12 : small ? 13 : 14, fontWeight: "500" } as TextStyle,
      };
    },
    get count(): TextStyle {
      return { fontSize: pointer ? 11 : 12, color: colors.faint, fontVariant: ["tabular-nums"] };
    },
  };
}

/**
 * A tab strip's look, the gallery's section switcher: a track
 * `controlSize.tabs` high (30 with a pointer, 40 on a touch screen), sunk
 * into the surface, the tabs sharing its width; the
 * selected tab's thumb (`indicatorStyle`, `finish.thumb`) springs to the next
 * one natively. `tab(state)`: a tab's props (the focus
 * ring, dimmed while disabled). Pair each tab with a `TabTitle`.
 */
export function tabsLook() {
  // The track's padding: a tab sits inside it.
  const inset = 2;
  const corner = (controlSize.tabs - 2 * inset) / 2;
  return {
    class: stripClass,
    indicatorClass: thumbDrop,
    get style(): ViewStyle {
      return {
        height: controlSize.tabs,
        flexDirection: "row",
        gap: 2,
        padding: inset,
        borderRadius: corner + inset,
        borderCurve: "continuous",
        backgroundColor: colors.well,
      };
    },
    get indicatorStyle(): ViewStyle {
      return { top: inset, bottom: inset, borderRadius: corner, borderCurve: "continuous", borderWidth: 1, ...finish.thumb };
    },
    tab(_state: TabState): TabLook {
      return {
        class: "group",
        style: { flex: 1, paddingHorizontal: 6, borderRadius: corner, borderCurve: "continuous", borderWidth: 1, borderColor: "transparent", alignItems: "center", justifyContent: "center" },
        get focusVisibleStyle() {
          return focusRing();
        },
        disabledStyle: { opacity: 0.5 },
      };
    },
  };
}

/**
 * An underlined tab strip's look: tabs as wide as their labels
 * (`controlSize.tabs` high), a 2-point line in the text's color (`indicatorStyle`) at the
 * strip's bottom that travels and stretches to the selected tab, over a
 * hairline (`rule`, a view under the strip: outside a scroll view holding
 * it, so its clipping never cuts the line). `tab(state)`: a tab's props
 * (hover on the others, a press that dims, the focus ring, dimmed while
 * disabled).
 */
export function underlineTabsLook() {
  return {
    get style(): ViewStyle {
      return { flexDirection: "row", gap: 2, paddingTop: 3 };
    },
    get indicatorStyle(): ViewStyle {
      return { bottom: 0, height: 2, borderRadius: 1, backgroundColor: colors.text };
    },
    get rule(): ViewStyle {
      return { pointerEvents: "none", position: "absolute", left: 0, right: 0, bottom: 0, height: 1, backgroundColor: colors.line };
    },
    tab(state: TabState): TabLook {
      return {
        class: "group",
        get style(): ViewStyle {
          return { height: controlSize.tabs, paddingHorizontal: 8, marginBottom: 4, borderRadius: radius.control, borderWidth: 1, borderColor: "transparent", justifyContent: "center" };
        },
        get hoverStyle() {
          return hoverOf(state);
        },
        activeStyle: { opacity: 0.7 },
        get focusVisibleStyle() {
          return focusRing();
        },
        disabledStyle: { opacity: 0.5 },
      };
    },
  };
}

/** The room a tab title's icon takes: the icon and the gap after it. */
export const TAB_ICON_ROOM = 14 + 6;

/**
 * A tab's label (and icon, and a count in a capsule): the text color while
 * selected, fading in as the indicator arrives (`motion.move`), the icon's
 * two tints crossing over. It keeps its natural width (never truncated) and
 * reports it without the icon (`onWidth`): the same whether the icon shows
 * or not, so a row deciding on its icons by it never flips back.
 * `underline`: a terminal marks the selected tab of an underlined strip by
 * underlining its label, where the strip's indicator, thinner than a Cell,
 * does not show.
 */
export function TabTitle(props: { name: string; selected: boolean; count?: number; icon?: IconName; underline?: boolean; onWidth?: (bare: number) => void }) {
  const on = follow(() => (props.selected ? 1 : 0), motion.move);
  const away = on.interpolate({ inputRange: [0, 1], outputRange: [1, 0] });
  return (
    <View
      onLayout={({ bounds }) => props.onWidth?.(bounds.size.width - (props.icon ? TAB_ICON_ROOM : 0))}
      style={{ flexDirection: "row", alignItems: "center", gap: 6, flexShrink: 0 }}
    >
      <If when={props.icon}>
        <View style={{ width: 14, height: 14 }}>
          <View style={{ position: "absolute", opacity: away }}>
            <Icon name={props.icon!} size={14} tint={colors.muted} />
          </View>
          <View style={{ position: "absolute", opacity: on }}>
            <Icon name={props.icon!} size={14} tint={colors.text} />
          </View>
        </View>
      </If>
      <Text
        class={labelClass(props.selected)}
        style={{
          numberOfLines: 1,
          fontSize: 13,
          fontWeight: "500",
          textDecorationLine: terminal && props.underline && props.selected ? "underline" : "none",
        }}
      >
        {props.name}
      </Text>
      <If when={props.count !== undefined}>
        <View style={{ minWidth: 18, height: 16, paddingHorizontal: 5, borderRadius: 8, alignItems: "center", justifyContent: "center", backgroundColor: colors.inset, borderWidth: 1, borderColor: colors.line }}>
          <Text style={{ fontSize: 10, fontWeight: "600", color: colors.muted, fontVariant: ["tabular-nums"] }}>{props.count}</Text>
        </View>
      </If>
    </View>
  );
}
