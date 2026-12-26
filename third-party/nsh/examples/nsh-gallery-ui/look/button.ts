// What a button looks like, shared by the gallery's `Button`, `RoundButton`
// and icon buttons and by the website's demos (`button()` in `demo.ts`).
import type { TextStyle, ViewStyle } from "nsh";
import { platform, token } from "nsh";
import { alpha, colors, finish, focusRing, ghostFill, hovered, radius, terminal, TERMINAL_COLUMN, TERMINAL_ROW, tints } from "../theme";
import { pressTransition } from "./press";

/**
 * `primary` and `accent`: the green fill (the one main action of a
 * decision area; a lit fill such as a counter's increment). `secondary`: a
 * raised neutral, the ordinary visible action. `ghost`: bare until the
 * pointer is over it, a quiet toolbar or inline action. `danger`: a
 * destructive action, the danger tone's tint, edge and text, as quiet as
 * `secondary`.
 */
export type ButtonKind = "primary" | "accent" | "secondary" | "ghost" | "danger";

/** A button's size: 24 / 28 / 34 points with a pointer, 36 / 40 / 48 on a touch screen. */
export type ButtonSize = "small" | "regular" | "large";

/** A value, or a function reading it where the look is applied (a signal). */
type Live<T> = T | (() => T);

/** Options of `buttonLook`, `buttonLabel` and `buttonGlyph` (the same object for all three). */
export interface ButtonLookOptions {
  /** Default `regular`. */
  size?: Live<ButtonSize | undefined>;
  /** Shown as chosen: what it opens is open (a menu's or a popover's
   * trigger), or it is the current one of a few. A raised button takes the
   * `on` fill, a ghost the neutral `accent` fill, a filled one its
   * pressed shade; no hover while selected. */
  selected?: Live<boolean | undefined>;
  /** No hover and no press feedback; dimmed to half (`disabledStyle`, shadcn's). */
  disabled?: Live<boolean | undefined>;
  /** Work started by it is going on: no hover and no press feedback, not dimmed. */
  busy?: Live<boolean | undefined>;
  /** More style (a flex, a width, a margin), over the look's. */
  style?: Live<ViewStyle | undefined>;
}

/** The sizes of a size: the height, the label's and the icon's size, the horizontal padding. */
export interface ButtonDimensions {
  height: number;
  font: number;
  icon: number;
  pad: number;
}

const pointer = platform.desktop;

/** A button's heights, label and icon sizes and paddings, by size: compact with a pointer, roomier on a touch screen. */
export const buttonSizes: Record<ButtonSize, ButtonDimensions> = pointer
  ? { small: { height: 24, font: 12, icon: 12, pad: 8 }, regular: { height: 28, font: 13, icon: 14, pad: 12 }, large: { height: 34, font: 14, icon: 15, pad: 16 } }
  : { small: { height: 36, font: 14, icon: 14, pad: 12 }, regular: { height: 40, font: 15, icon: 16, pad: 16 }, large: { height: 48, font: 17, icon: 18, pad: 20 } };

/**
 * A margin that hangs a ghost button's padding past the content edge on
 * `side`, so its label lines up with the text beside it (a section head's
 * trailing action, a row's first page) and only its hover fill reaches
 * past, as a list row's does. None in the terminal, whose buttons are
 * bracketed words.
 */
export function ghostOutdent(side: "left" | "right", size: ButtonSize = "regular"): ViewStyle {
  if (terminal) return {};
  const pad = -buttonSizes[size].pad;
  return side === "left" ? { marginStart: pad } : { marginEnd: pad };
}

/** The smallest target a finger gets (Accessibility, "Touch targets"). */
const TOUCH_TARGET = 44;

/** How far presses count past a control `height` tall, so a finger gets 44
 * points without the control looking bigger: none with a pointer. */
const slop = (height: number) => (pointer || terminal ? undefined : Math.max(0, (TOUCH_TARGET - height) / 2) || undefined);

/** The properties a button's states change, eased over 150 ms: a press only
 * shades a button, which keeps its size. */
const transition = pressTransition("background-color, border-color, box-shadow");

const read = <T,>(v: Live<T> | undefined): T | undefined => (typeof v === "function" ? (v as () => T)() : v);

const dimensions = (o?: ButtonLookOptions) => buttonSizes[read(o?.size) ?? "regular"];
const filled = (kind: ButtonKind) => kind === "primary" || kind === "accent";

/** The fill, edge and shadow of a kind at rest (or selected). A disabled filled button gives up the green for the
 * neutral raised fill, quieter than the enabled buttons beside it. */
function rest(kind: ButtonKind, selected: boolean, disabled = false): ViewStyle {
  if (filled(kind) && disabled) return finish.raised;
  if (filled(kind)) return selected ? finish.accentPressed : finish.accent;
  if (kind === "danger") {
    return selected ? finish.dangerPressed : finish.danger;
  }
  if (kind === "ghost") return { backgroundColor: selected ? token("accent") : ghostFill(), borderColor: "transparent" };
  // Selected stays on: `on`, apart from rest and from hover in both
  // appearances (a sunk `pressed` is a press's, too faint to hold).
  return selected ? finish.on : finish.clear;
}

/**
 * A button's props (spread them: `<Button {...buttonLook("primary")}>`, or
 * on a `View` with `onPress`): its style and its states. One row, its label
 * center; 28 points tall with a
 * pointer, 40 on a touch screen (`small` 24 / 36, `large` 34 / 48), a hit
 * slop making a touch target 44 points. Under the pointer a raised button
 * lightens, a ghost gets a whisper of the text color, a filled one a touch
 * of transparency; pressed it keeps its size and
 * shades (a raised button's inner shade, a filled one dims). Keyboard
 * focus: `focusRing()`. Disabled: half opacity, no hover or press (a filled one on the raised fill, its label muted). Pair it with
 * `buttonLabel` for the label and `buttonGlyph` for an icon.
 */
export function buttonLook(kind: Live<ButtonKind> = "secondary", o?: ButtonLookOptions) {
  const k = () => read(kind) ?? "secondary";
  const idle = () => !!read(o?.disabled) || !!read(o?.busy);
  return {
    get style(): ViewStyle {
      const dims = dimensions(o);
      return {
        height: terminal ? TERMINAL_ROW : dims.height,
        paddingHorizontal: terminal ? TERMINAL_COLUMN : dims.pad,
        borderRadius: dims.height / 2,
        borderWidth: 1,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        gap: pointer ? 6 : 8,
        ...rest(k(), !!read(o?.selected), !!read(o?.disabled)),
        ...transition,
        ...read(o?.style),
      };
    },
    get hoverStyle(): ViewStyle | undefined {
      if (idle() || read(o?.selected)) return undefined;
      const kind = k();
      if (filled(kind)) return finish.accentHover;
      if (kind === "danger") return { borderColor: alpha(colors.danger, 0.34) };
      return kind === "ghost" ? hovered() : finish.clearHover;
    },
    get activeStyle(): ViewStyle | undefined {
      if (idle()) return undefined;
      const kind = k();
      if (filled(kind)) return finish.accentPressed;
      if (kind === "danger") return finish.dangerPressed;
      // A ghost has no edge or shade in any state, its fill alone.
      return kind === "ghost" ? { backgroundColor: alpha(colors.text, 0.085) } : finish.clearPressed;
    },
    get focusVisibleStyle(): ViewStyle {
      return focusRing();
    },
    disabledStyle: { opacity: 0.5 } as ViewStyle,
    get hitSlop(): number | undefined {
      return slop(dimensions(o).height);
    },
  };
}

/** The color of a kind's label and icon; a disabled filled button's, on the neutral fill, is muted. */
function ink(live: Live<ButtonKind>, disabled = false) {
  const kind = read(live) ?? "secondary";
  if (filled(kind) && disabled) return colors.muted;
  return filled(kind) ? colors.onAccent : kind === "danger" ? colors.danger : colors.text;
}

/** The label of a `buttonLook` of the same kind and options: 13 points with a pointer, 15 on a touch screen (`small` 12 / 14, `large` 14 / 17), regular weight. */
export function buttonLabel(kind: Live<ButtonKind> = "secondary", o?: ButtonLookOptions): TextStyle {
  return {
    get color() {
      return ink(kind, !!read(o?.disabled));
    },
    get fontSize() {
      return dimensions(o).font;
    },
    fontWeight: "400",
  };
}

/** An icon beside the label of a `buttonLook` (`<Icon {...buttonGlyph(..)} />`): its size and color. */
export function buttonGlyph(kind: Live<ButtonKind> = "secondary", o?: ButtonLookOptions) {
  return {
    get size() {
      return dimensions(o).icon;
    },
    get tint() {
      return ink(kind, !!read(o?.disabled));
    },
  };
}

/** Options of `iconButtonLook` and `iconButtonGlyph`. */
export interface IconButtonLookOptions {
  /** Chosen (a favorite, a shown sidebar): a neutral fill, the icon in the text's color, no hover. */
  on?: Live<boolean | undefined>;
  /** `danger`: its icon in the danger tone, the tone's tint under the pointer. */
  tone?: "danger";
  /** `ghost` (default): bare until the pointer is over it; `secondary`: raised. */
  variant?: "ghost" | "secondary";
  /** No hover and no press feedback; dimmed to half. */
  disabled?: Live<boolean | undefined>;
}

/**
 * An icon-only button's props (spread them on a `Button` or a `View` with
 * `onPress`): a square of 28 points with a pointer, 40 on a touch screen
 * (a hit slop making 44), `radius.control`. A ghost by default, raised as
 * `secondary`; `on` takes a neutral fill. Pressed it takes its shade at the
 * same size. The terminal sizes it to its label.
 */
export function iconButtonLook(o: IconButtonLookOptions = {}) {
  const side = pointer ? 28 : 40;
  const raised = o.variant === "secondary";
  return {
    get style(): ViewStyle {
      const on = !!read(o.on);
      return {
        width: terminal ? undefined : side,
        height: terminal ? undefined : side,
        alignItems: "center",
        justifyContent: "center",
        borderRadius: side / 2,
        borderWidth: 1,
        borderColor: "transparent",
        backgroundColor: on ? alpha(colors.text, 0.08) : ghostFill(),
        ...(raised && !on ? finish.raised : {}),
        ...transition,
      };
    },
    get hoverStyle(): ViewStyle | undefined {
      if (read(o.on) || read(o.disabled)) return undefined;
      return o.tone === "danger" ? { backgroundColor: tints.danger } : raised ? finish.hover : hovered();
    },
    get activeStyle(): ViewStyle | undefined {
      if (read(o.disabled)) return undefined;
      return raised ? finish.pressed : { backgroundColor: alpha(colors.text, 0.085) };
    },
    get focusVisibleStyle(): ViewStyle {
      return focusRing();
    },
    disabledStyle: { opacity: 0.5 } as ViewStyle,
    hitSlop: slop(side),
  };
}

/** The icon of an `iconButtonLook` of the same options: 15 points with a pointer, 18 on a touch screen; the text's when `on`, else the tone's, the text's (raised) or muted. */
export function iconButtonGlyph(o: IconButtonLookOptions = {}) {
  return {
    size: pointer ? 15 : 18,
    get tint() {
      return read(o.on) ? colors.text : o.tone === "danger" ? colors.danger : o.variant === "secondary" ? colors.text : colors.muted;
    },
  };
}

/**
 * A round icon button's props (a composer's send, a player's play):
 * `primary` the green fill, `secondary` raised; `size` across (28 with a
 * pointer, 40 on a touch screen, a hit slop making 44). Under the pointer
 * it lightens; pressed it takes its shade at the same size.
 */
export function roundButtonLook(variant: "primary" | "secondary" = "primary", o: { size?: number; disabled?: Live<boolean | undefined> } = {}) {
  const side = o.size ?? (pointer ? 28 : 40);
  const primary = variant === "primary";
  return {
    get style(): ViewStyle {
      return {
        width: side,
        height: side,
        borderRadius: side / 2,
        alignItems: "center",
        justifyContent: "center",
        borderWidth: 1,
        ...(primary ? finish.accent : finish.clear),
        ...transition,
      };
    },
    get hoverStyle(): ViewStyle | undefined {
      if (read(o.disabled)) return undefined;
      return primary ? finish.accentHover : finish.clearHover;
    },
    get activeStyle(): ViewStyle | undefined {
      if (read(o.disabled)) return undefined;
      return primary ? finish.accentPressed : finish.clearPressed;
    },
    get focusVisibleStyle(): ViewStyle {
      return focusRing();
    },
    disabledStyle: { opacity: 0.5 } as ViewStyle,
    hitSlop: slop(side),
  };
}

/** The icon of a `roundButtonLook`: 42% of its size, on the fill's color. */
export function roundButtonGlyph(variant: "primary" | "secondary" = "primary", size?: number) {
  return {
    size: (size ?? (pointer ? 28 : 40)) * 0.42,
    get tint() {
      return variant === "primary" ? colors.onAccent : colors.text;
    },
  };
}

/** Options of `splitButtonLook`'s halves. */
export interface SplitSegmentOptions {
  /** Shaded as pressed while what it opens is open (the menu half's menu). */
  selected?: Live<boolean | undefined>;
  /** No hover and no press feedback. */
  disabled?: Live<boolean | undefined>;
  /** An icon alone (the menu half's chevron): its shade is a circle. */
  round?: boolean;
  /** More style (a width, a padding), over the look's. */
  style?: Live<ViewStyle | undefined>;
}

/**
 * A split button: a main action and the menu of its variants in one
 * silhouette of a kind's finish (`frame`, a row clipping its halves), the
 * two halves (`segment()`, each a pressable with its own hover, press and
 * focus) and the hairline between them (`divider`, spread on a `View`),
 * which fades out while the pointer is over the pair. A half carries no fill
 * of its own: under the pointer it takes a whisper of the label's color, a
 * deeper one pressed or while its menu is open, inset from the silhouette
 * with corners of its own (`round`: a circle) so no shade ends in a straight
 * cut across the button. The frame and the halves are a `buttonLook` of the same kind and
 * size; the label and icons take `buttonLabel` / `buttonGlyph`.
 */
export function splitButtonLook(kind: Live<ButtonKind> = "primary", o?: ButtonLookOptions) {
  const shade = (a: number) => alpha(ink(kind), a);
  const inset = terminal ? 0 : 3;
  return {
    frame: {
      class: "group",
      get style(): ViewStyle {
        return {
          flexDirection: "row",
          alignItems: "center",
          borderRadius: dimensions(o).height / 2,
          borderWidth: 1,
          overflow: "hidden",
          ...rest(read(kind) ?? "primary", false),
          ...transition,
          ...read(o?.style),
        };
      },
    },
    segment(s?: SplitSegmentOptions) {
      return {
        get style(): ViewStyle {
          const dims = dimensions(o);
          const side = dims.height - 2 * inset;
          return {
            height: terminal ? TERMINAL_ROW : side,
            width: s?.round && !terminal ? side : undefined,
            margin: inset,
            paddingHorizontal: terminal ? TERMINAL_COLUMN : s?.round ? 0 : dims.pad - inset,
            borderRadius: terminal ? 0 : side / 2,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "center",
            gap: pointer ? 6 : 8,
            backgroundColor: read(s?.selected) ? shade(0.12) : "transparent",
            ...transition,
            ...read(s?.style),
          };
        },
        get hoverStyle(): ViewStyle | undefined {
          return read(s?.disabled) || read(s?.selected) ? undefined : { backgroundColor: shade(0.08) };
        },
        get activeStyle(): ViewStyle | undefined {
          return read(s?.disabled) ? undefined : { backgroundColor: shade(0.12) };
        },
        get focusVisibleStyle(): ViewStyle {
          return focusRing(-2);
        },
        // Taller only: the halves touch, so a finger's slop stays off their shared edge.
        get hitSlop() {
          const v = slop(dimensions(o).height) ?? 0;
          return inset + v ? { top: inset + v, bottom: inset + v, left: inset, right: inset } : undefined;
        },
      };
    },
    // A short, soft seam inset from the edges, so the two halves read as one button rather than two boxes.
    divider: {
      class: "transition-opacity duration-150 motion-reduce:transition-none group-hover:opacity-0",
      get style(): ViewStyle {
        return { width: 1, alignSelf: "stretch", marginVertical: 8, borderRadius: 1, backgroundColor: shade(0.14) };
      },
    },
  };
}
