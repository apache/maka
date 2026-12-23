package com.longbridge.nsh;

/** The colors a selection is drawn in, from its {@code selectionColor}, as on the other platforms. */
final class SelectionColors {
    private SelectionColors() {}

    /**
     * The handles' tint: the color made opaque (Rust's {@code nsh_core::selection::handle_color}). A translucent
     * color is the highlight as written, but a handle is a control the finger has to find, as solid as the theme's
     * own; a transparent one stays transparent, the handles hidden with the highlight (a code field that draws its
     * own selection sets one).
     */
    static int handle(int color) {
        return (color >>> 24) == 0 ? color : color | 0xff000000;
    }
}
