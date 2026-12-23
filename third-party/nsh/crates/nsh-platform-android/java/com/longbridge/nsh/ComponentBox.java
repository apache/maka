package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;

/** The box of a registered native component: laid out by the core, filled by the component's view. */
@SuppressLint("ViewConstructor")
final class ComponentBox extends Box {
    NshComponent component;
    /** The names of its animated prop slots ({@code MountItem::ComponentPropSlots}). */
    String[] slots;
    /** Slot -> the bits of the value last handed to the component. */
    private final android.util.SparseIntArray handed = new android.util.SparseIntArray();

    ComponentBox(Context context, Mounter mounter, int id) {
        super(context, mounter, id);
    }

    /**
     * NSH's keyboard focus landed here ({@link #takeKeyFocus}) and has not left the box: the component hears
     * {@link NshComponent#blur} when it does.
     */
    private boolean keyFocused;
    /** The component took that focus into a view of its own: the box reports it as its node's focus. */
    private boolean componentFocused;
    private final android.view.ViewTreeObserver.OnGlobalFocusChangeListener focusLeave = (old, now) -> {
        if (keyFocused && !within(now)) left(true);
    };

    /**
     * NSH's keyboard focus landed on the box, a Tab stop (its element is {@code focusable}): Tab or Shift+Tab
     * ({@link NshComponent#FOCUS_FORWARD}, {@link NshComponent#FOCUS_BACKWARD}), or {@code ref.focus()} or a press
     * ({@link NshComponent#FOCUS_PROGRAMMATIC}). The component takes it into a view of its own, else {@code hold}
     * focuses the box itself. Whether either has the focus.
     */
    boolean takeKeyFocus(int direction, java.util.function.BooleanSupplier hold) {
        NshComponent c = component;
        boolean taken = false;
        if (c != null) {
            try {
                taken = c.focus(direction);
            } catch (RuntimeException e) {
                android.util.Log.e("nsh", "native component threw in focus()", e);
            }
        }
        boolean byComponent = taken;
        if (!taken) taken = hold.getAsBoolean();
        if (!taken) return false;
        if (!keyFocused) {
            keyFocused = true;
            getViewTreeObserver().addOnGlobalFocusChangeListener(focusLeave);
        }
        if (byComponent && !componentFocused) {
            componentFocused = true;
            mounter.componentFocused(id, true);
        }
        return true;
    }

    private boolean within(android.view.View view) {
        for (android.view.View v = view; v != null; ) {
            if (v == this) return true;
            android.view.ViewParent parent = v.getParent();
            v = parent instanceof android.view.View ? (android.view.View) parent : null;
        }
        return false;
    }

    /** The focus left the box (`tell`: the component and the app hear it). */
    private void left(boolean tell) {
        keyFocused = false;
        android.view.ViewTreeObserver observer = getViewTreeObserver();
        if (observer.isAlive()) observer.removeOnGlobalFocusChangeListener(focusLeave);
        boolean reported = componentFocused;
        componentFocused = false;
        if (!tell) return;
        if (reported) mounter.componentFocused(id, false);
        NshComponent c = component;
        if (c != null) c.blur();
    }

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        // Moved to the activity made again ({@code Mounter.moving}) with the focus.
        if (keyFocused) getViewTreeObserver().addOnGlobalFocusChangeListener(focusLeave);
    }

    @Override
    protected void onDetachedFromWindow() {
        if (keyFocused) {
            if (mounter.moving) {
                android.view.ViewTreeObserver observer = getViewTreeObserver();
                if (observer.isAlive()) observer.removeOnGlobalFocusChangeListener(focusLeave);
            } else {
                left(true);
            }
        }
        super.onDetachedFromWindow();
    }

    void attach(NshComponent component) {
        this.component = component;
        handed.clear();
        // Its own child, at the box's size (the core places no children here).
        addView(component.view());
        filled();
    }

    /**
     * The element's background color (its {@code class} / {@code style}) changed, or the component came: a
     * component whose view covers the box with a color of its own takes it ({@code TabBar}'s bar).
     */
    void filled() {
        if (component instanceof TabBarComponent) ((TabBarComponent) component).setElementBackground(decor.fill);
    }

    /**
     * A component that takes the box's fill as its own color ({@link #filled}) is that look: out of sight, the box
     * draws nothing either. {@code TabBar}'s bar keeps its element's frame while it is hidden ({@code hidden}, or a
     * pushed page's {@code hidesBottomBarWhenPushed}), and the element's background, borders and shadows would
     * otherwise stay over the strip it leaves to the page below. The box draws them until the bar is gone (through
     * its slide out) and again from the moment it comes back.
     */
    @Override
    public void draw(android.graphics.Canvas canvas) {
        if (component instanceof TabBarComponent && component.view().getVisibility() == GONE) return;
        super.draw(canvas);
    }

    /** Hands animated slot {@code slot} to the component when it changed (outputs come on every frame). */
    void setAnimated(int slot, boolean color, float value) {
        NshComponent c = component;
        if (c == null || slots == null || slot < 0 || slot >= slots.length) return;
        int bits = Float.floatToRawIntBits(value);
        int at = handed.indexOfKey(slot);
        if (at >= 0 && handed.valueAt(at) == bits) return;
        handed.put(slot, bits);
        if (color) c.setAnimatedColor(slots[slot], bits);
        else c.setAnimatedNumber(slots[slot], value);
    }

    /** Its bindings changed: what is bound is handed over again. */
    void forgetAnimated() {
        handed.clear();
    }

    /** The element is gone, or its app stopped: tells the component once. */
    void destroy() {
        NshComponent c = component;
        if (c == null) return;
        if (keyFocused) left(false);
        // Cleared first, so it is told once even if destroy() throws.
        component = null;
        try {
            c.destroy();
        } finally {
            removeAllViews();
        }
    }

    @Override
    protected void onMeasure(int widthSpec, int heightSpec) {
        int w = MeasureSpec.getSize(widthSpec), h = MeasureSpec.getSize(heightSpec);
        setMeasuredDimension(w, h);
        int exactW = MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY);
        int exactH = MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY);
        for (int i = 0; i < getChildCount(); i++) getChildAt(i).measure(exactW, exactH);
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        for (int i = 0; i < getChildCount(); i++) getChildAt(i).layout(0, 0, r - l, b - t);
    }
}
