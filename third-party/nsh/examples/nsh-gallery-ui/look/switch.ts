// What a switch looks like, shared by the gallery's `Toggle` and switch rows
// and by the website's demos (`{...switchLook(..)}` on `nsh/base`'s `Switch`).
import type { ViewStyle } from "nsh";
import { platform } from "nsh";
import { colors, finish, follow, motion, terminal, TERMINAL_COLUMN, TERMINAL_ROW } from "../theme";
import { dropEasing } from "./press";
import { knobTravel, type SwitchGeometry, switchGeometries, switchSlop } from "./switch-geometry";

/** A switch's size on a touch screen; with a pointer both are 28 × 16. */
export type SwitchSize = "small" | "regular";

/** The props `switchLook` gives a `Switch`. */
export interface SwitchLook {
  /** Mirrors the track right to left, so the knob rests at the start there. */
  readonly trackClass: string;
  readonly trackStyle: ViewStyle;
  /** The knob held: a drop of water, wider toward the track's middle. */
  readonly thumbClass: string;
  readonly thumbStyle: ViewStyle;
}

const pointer = platform.desktop;

/**
 * A held knob, 1.42 times as wide. The scale also stretches the knob's
 * travel, so on, the shift takes back (travel + knob) x 0.42 of its size.
 */
const heldKnob = {
  pointer: "origin-left active:scale-x-[1.42] active:scale-y-[1.12] checked:active:-translate-x-[10.08px]",
  regular: "origin-left active:scale-x-[1.42] active:scale-y-[1.12] checked:active:-translate-x-[15.96px]",
  small: "origin-left active:scale-x-[1.42] active:scale-y-[1.12] checked:active:-translate-x-[12.6px]",
};

/** The track and knob of a size, here (a pointer, a touch screen, the terminal). */
function geometry(size: SwitchSize): SwitchGeometry {
  if (terminal) return { width: 5 * TERMINAL_COLUMN, height: TERMINAL_ROW, border: 1, inset: 0, knob: TERMINAL_ROW };
  return pointer ? switchGeometries.pointer : switchGeometries[size];
}

/**
 * The gallery's switch, as the props of `Switch`'s parts (spread them:
 * `<Switch {...switchLook(() => on())}>`): a flat grey track that
 * turns the brand's green, and a plain white knob that springs across, both
 * natively. The knob keeps its size on and off. `on` is the value the app owns: the knob follows it,
 * from a press or from elsewhere. 28 × 16 with a pointer; on a touch screen
 * 42 × 24 (`small`: 34 × 20); the terminal's is one row, as wide as its
 * glyph (`[off]`). The knob is as far from the track's edge on as off
 * (`knobTravel`). Read the styles in JSX, so the appearance is followed.
 * A switch that stands alone takes `switchHitSlop` too; one that is a row
 * with its label is its own target.
 */
export function switchLook(on: () => boolean, size: SwitchSize = "regular"): SwitchLook {
  const g = geometry(size);
  // The knob travels as gpui-kit's does (`spring_move`), the track's color
  // with it; with reduced motion both change in place.
  const t = follow(() => (on() ? 1 : 0), motion.move);
  const x = t.interpolate({ inputRange: [0, 1], outputRange: [0, knobTravel(g)] });
  return {
    // The knob sits at the track's physical left (`left`, which keeps its
    // side) and travels right; right to left the whole track is mirrored, so
    // it rests at the start and springs toward the end in either direction.
    trackClass: "rtl:-scale-x-100",
    // Held, the knob swells toward the track's middle. The scale is its own
    // property and also stretches the travel (`transform`, inside it): on,
    // the shift takes that back, so the knob keeps its gap at the end.
    thumbClass: terminal
      ? ""
      : `${dropEasing} ${pointer ? heldKnob.pointer : heldKnob[size]}`,
    get trackStyle(): ViewStyle {
      return {
        width: g.width,
        height: g.height,
        borderRadius: g.height / 2,
        padding: g.inset,
        backgroundColor: t.interpolate({ inputRange: [0, 1], outputRange: [colors.track, colors.light] }),
        borderWidth: g.border,
        borderColor: "transparent",
      };
    },
    get thumbStyle(): ViewStyle {
      return {
        position: "absolute",
        left: g.inset,
        top: g.inset,
        width: g.knob,
        height: g.knob,
        borderRadius: g.knob / 2,
        ...(on() ? finish.knobOn : finish.knob),
        transform: [{ translateX: x }],
      };
    },
  };
}

/**
 * The hit slop of a switch that stands alone (its track is all of it), so
 * a finger gets 44 points without the track looking bigger: none with a
 * pointer or in the terminal. Leave it off a switch that is a row with its
 * label: the row is the target, and a slop would reach into the rows next
 * to it, which take presses before it where they overlap.
 */
export function switchHitSlop(size: SwitchSize = "regular"): { top: number; bottom: number; left: number; right: number } | undefined {
  return pointer || terminal ? undefined : switchSlop(geometry(size));
}
