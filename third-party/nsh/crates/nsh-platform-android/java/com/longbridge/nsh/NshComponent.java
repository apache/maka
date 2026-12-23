package com.longbridge.nsh;

import android.view.View;

/**
 * A native component the app registers for {@code nativeComponent(name, ...)}
 * in JS ({@code nsh/native}): a map, a player, any view of the app's own.
 * Register a {@link Factory} with {@link NshView#registerComponent}. Called on
 * the UI thread.
 */
public interface NshComponent {
    /**
     * Its view; it fills the box nsh lays out (decoration, frame and touches
     * are the box's).
     *
     * @return the view
     */
    View view();

    /**
     * Prop {@code name} changed. Every prop the app set comes right after
     * the component is made.
     *
     * @param name the prop
     * @param value JSON as Java objects ({@code String}, {@code Number},
     *     {@code Boolean}, {@code java.util.List}, {@code java.util.Map}), or
     *     null when removed (or JSON {@code null})
     */
    void setProp(String name, Object value);

    /**
     * Prop {@code name}, bound to an animated value, moved to {@code value}
     * (called on the frames it changes, without JS). By default it is
     * {@link #setProp} with a {@code Double}.
     *
     * @param name the prop
     * @param value the animated value
     */
    default void setAnimatedNumber(String name, double value) {
        setProp(name, value);
    }

    /**
     * Prop {@code name}, bound to an animated color, moved to {@code argb}
     * (an {@code android.graphics.Color} int). By default it is
     * {@link #setProp} with an {@code Integer}.
     *
     * @param name the prop
     * @param argb the color
     */
    default void setAnimatedColor(String name, int argb) {
        setProp(name, argb);
    }

    /**
     * JS called {@code ref.command(name, args)}.
     *
     * @param name the command
     * @param args its arguments, as for {@link #setProp}
     */
    default void command(String name, Object args) {}

    /** {@link #focus} direction: Tab reached the component; its first control takes the focus. */
    int FOCUS_FORWARD = View.FOCUS_FORWARD;
    /** {@link #focus} direction: Shift+Tab reached the component; its last control takes the focus. */
    int FOCUS_BACKWARD = View.FOCUS_BACKWARD;
    /** {@link #focus} direction: {@code ref.focus()} (or a press) focused the component. */
    int FOCUS_PROGRAMMATIC = 0;

    /**
     * NSH's keyboard focus landed on the component, whose element is
     * {@code focusable} (only those are Tab stops). By default it declines
     * and its box holds the focus.
     *
     * @param direction {@link #FOCUS_FORWARD}, {@link #FOCUS_BACKWARD} or
     *     {@link #FOCUS_PROGRAMMATIC}
     * @return true when it moved the focus into a view of its own
     *     ({@code requestFocus})
     */
    default boolean focus(int direction) {
        return false;
    }

    /** NSH's keyboard focus left the component, after a {@link #focus}. */
    default void blur() {}

    /**
     * The element is gone: removed by the app, or its app stopped
     * ({@link NshView#destroy}, or another app loaded in its place). Called
     * once; release what the component holds here.
     */
    default void destroy() {}

    /** Makes a component for each element. */
    interface Factory {
        /**
         * Makes a component.
         *
         * @param context what the component can tell its app
         * @return the component
         */
        NshComponent create(NshComponentContext context);
    }
}
