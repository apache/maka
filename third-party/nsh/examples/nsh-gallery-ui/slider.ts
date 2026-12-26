import type { TextStyle, ViewStyle } from "nsh";
import { platform } from "nsh";
import { dropEasing } from "./look/press";
import { alpha, colors, finish } from "./theme";

/** Options of `sliderLook`. */
export interface SliderLookOptions {
  /** A vertical slider: the rail 8 wide, the thumb 8 × 16. */
  vertical?: boolean;
  /** The value column after the track (`children`: a 42-point label). */
  value?: boolean;
}

/** The value column's label (`<Text class={sliderValueClass}
 * style={sliderValueStyle()}>`): 42 points, right aligned, monospaced, its
 * line as tall as its type so it centers on the rail. */
export const sliderValueClass = "w-[42px] text-right font-mono text-[11px] leading-none";

/** The value column label's color: the soft text color (60% of the
 * text's). */
export const sliderValueStyle = (): TextStyle => ({ color: alpha(colors.text, 0.6) });

/**
 * A `Slider`'s parts (spread them: `<Slider {...sliderLook()}>`): a rail
 * sunk into the surface and a round thumb on it: a 4-point rail and a
 * 14-point thumb with a pointer (a 20-point band around the rail takes
 * presses), 6 and 20 on a touch screen (a 32-point band). Under the pointer the thumb lightens, the
 * keyboard's focus rings the thumb in the theme's `ring` (not after a press
 * or a drag), a disabled slider fades to 50% (transitions still with reduced
 * motion).
 *
 * Only what never changes is here, so the spread reads no signal: a spread
 * is evaluated where the slider is made, and a signal read there would make
 * the slider again when it changes (in the middle of a drag). The colors are
 * getters, read by the slider's props as the appearance changes; the fill
 * (`rangeStyle={sliderFill(..)}`) and `disabled` are props of their own.
 */
export function sliderLook(o: SliderLookOptions = {}) {
  const vertical = !!o.vertical;
  const pointer = platform.desktop;
  const thumb = pointer ? 14 : 20;
  // The band keeps half a thumb free at each end, so the thumbs stay inside.
  const band = vertical
    ? `${pointer ? "w-5" : "w-8"} ${pointer ? "h-32" : "h-36"} items-center ${pointer ? "py-[7px]" : "py-[10px]"}`
    : `${pointer ? "h-5" : "h-8"} justify-center ${pointer ? "px-[7px]" : "px-[10px]"}`;
  const fade = "transition duration-150 motion-reduce:transition-none";
  return {
    class: o.value ? "flex-row items-center gap-2" : undefined,
    trackClass: `${band} ${o.value ? "flex-1" : ""} cursor-pointer ${fade} disabled:opacity-50 disabled:cursor-not-allowed`,
    indicatorClass: `${vertical ? (pointer ? "w-1" : "w-1.5") + " h-full" : pointer ? "h-1" : "h-1.5"} rounded-full`,
    get indicatorStyle(): ViewStyle {
      return {
        backgroundColor: colors.track,
        boxShadow: `inset 0 0 0 1px ${finish.track.borderColor}, ${finish.track.boxShadow}`,
      };
    },
    rangeClass: "rounded-full",
    // The keyboard's ring on the thumb that has the focus (`focus-visible:`:
    // not after a press or a drag). An outline, which the knob's shadow in
    // `thumbStyle` leaves alone.
    // Held, the thumb is a drop of water: larger, longer along the rail.
    thumbClass: `rounded-full ${dropEasing} hover:brightness-105 ${vertical ? "active:scale-x-[1.15] active:scale-y-[1.45]" : "active:scale-x-[1.45] active:scale-y-[1.15]"} active:opacity-85 focus-visible:outline-3 focus-visible:outline-ring/50 disabled:brightness-100`,
    get thumbStyle(): ViewStyle {
      return { width: thumb, height: thumb, borderWidth: 1, ...finish.knob };
    },
  };
}

/**
 * A `Slider`'s fill (`rangeStyle`): the accent's run along the rail, a
 * little lighter at the top, edged a shade deeper. `from` and `to` are where
 * the fill starts and ends along the track, from 0 to 1 (unused: the run is
 * one color along its length, kept for the callers).
 */
export function sliderFill(_from: number, _to: number, vertical = false): ViewStyle {
  return {
    backgroundImage: vertical ? finish.fill.backgroundImage?.replace("180deg", "90deg") : finish.fill.backgroundImage,
    borderWidth: 1,
    borderColor: finish.fill.borderColor,
  };
}

/**
 * A thumb's value bubble (the content of `renderThumb`: `<View
 * class={sliderBubbleClass()}><Text class={sliderBubbleText}>`): a
 * tooltip's popover surface centered 6 points above its thumb (a 14-point
 * thumb with a pointer, 20 on a touch screen, as `sliderLook`). It shows
 * while the pointer is over its thumb, while a drag moves the thumb (a press
 * on the track too) and with the keyboard's focus on it, fading in as it
 * rises 2 points (the fade alone with reduced motion). The slider moves it
 * with the thumb and switches its states natively: nothing is drawn again.
 */
export function sliderBubbleClass(): string {
  const lift = (platform.desktop ? 14 : 20) + 6;
  const shown = (variant: string) => `${variant}:opacity-100 ${variant}:translate-y-0`;
  return [
    `absolute bottom-[${lift}px] left-1/2 -translate-x-1/2 translate-y-0.5 opacity-0`,
    "rounded-md border border-border bg-popover px-1.5 py-0.5 shadow-sm",
    "transition duration-150 motion-reduce:transition-opacity",
    shown("group-hover"),
    shown("group-data-dragging"),
    shown("group-focus-visible"),
  ].join(" ");
}

/** A value bubble's text (`class`): one line of 11-point figures in the popover's foreground. */
export const sliderBubbleText = "whitespace-nowrap text-[11px] leading-4 tabular-nums text-popover-foreground";
