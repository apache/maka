// A press's feedback, native: a control lightens while pressed and eases
// back (Design Guides, "Motion"), from its `activeStyle`, so it never waits
// for JS. It keeps its size: a control that shrinks moves its label under
// the pointer. Shared by the controls' looks, `Press` and `tabPress`.
import type { ViewStyle } from "nsh";

/** The easing of a press and of the state changes beside it: 150 ms, ease-out. */
export const pressEasing = { transitionDuration: 150, transitionTimingFunction: "ease-out" } satisfies ViewStyle;

/** A `style`'s transition for a press's fade: `opacity`, and `also` (more
 * of CSS's property names the control's states change, as
 * `"background-color, border-color"`) alike, over `pressEasing`. */
export function pressTransition(also?: string): ViewStyle {
  return { transitionProperty: also ? `${also}, opacity` : "opacity", ...pressEasing };
}

/** A pressed control's `activeStyle`: lighter, the same size. Spread it
 * after the control's own pressed shade; `pressTransition` eases it. */
export const pressFade = { opacity: 0.7 } satisfies ViewStyle;

/**
 * The easing (classes) of a knob or a thumb that is held like a drop of
 * water: while pressed it swells past its rest size, wider than tall, and
 * lets a little of what is under it through; released, it settles back. With
 * reduced motion it changes at once. Its look adds the size, by `scale`, so
 * nothing around it moves.
 */
export const dropEasing = "transition duration-200 ease-out motion-reduce:transition-none";
