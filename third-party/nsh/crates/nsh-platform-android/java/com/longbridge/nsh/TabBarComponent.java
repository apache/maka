package com.longbridge.nsh;

import android.animation.Animator;
import android.animation.AnimatorListenerAdapter;
import android.app.Activity;
import android.content.Context;
import android.content.res.ColorStateList;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Insets;
import android.graphics.Typeface;
import android.graphics.drawable.BitmapDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.StateListDrawable;
import android.os.Build;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.Future;
import java.util.function.BooleanSupplier;
import java.util.function.Consumer;

/**
 * {@code nsh/mobile}'s {@code TabBar} on Android: Material 3 Expressive's
 * navigation bar, the short one (the system's look, as {@code NavStack}'s
 * toolbar has it), made of the framework's views: each tab an icon in its
 * active indicator over its label, on the element's background color (the
 * app gives it the page's), else the theme's {@code background}, else in the
 * system's dynamic colors on Android 12 and later and Material's baseline
 * colors before. The app places
 * it and shows the selected tab's content; at the bottom of the window the
 * bar reaches under the navigation bar, as Material's does.
 */
final class TabBarComponent implements NshComponent {
    /** Its name ({@code nsh_core::platform::TAB_BAR_COMPONENT}). */
    static final String NAME = "nsh/tab-bar";

    /**
     * Material 3 Expressive's short navigation bar ({@code md.comp.nav-bar}): the bar's height (its least: a label
     * scaled up by the font size makes it taller), the vertical item's indicator size, the icon's and the label's
     * (Label Medium).
     */
    private static final float BAR_DP = 64, INDICATOR_W_DP = 56, INDICATOR_H_DP = 32, ICON_DP = 24, LABEL_SP = 12;
    /** Material 3's badges: the small one's size, the large one's height and label size. */
    private static final float DOT_DP = 6, BADGE_DP = 16, BADGE_SP = 11;
    /**
     * A tab's space above its indicator, between the indicator and the label, and below the label: the vertical
     * item's container space above and below, and its indicator-to-label space.
     */
    private static final float TOP_DP = 6, LABEL_GAP_DP = 4, BOTTOM_DP = 6;
    /**
     * The windows whose navigation bar contrast the bars at their bottom turned off ({@link Bar#holdContrast}): how
     * many bars hold it, and the window's own setting (1: enforced), put back when the last of them leaves.
     */
    private static final Map<Window, int[]> contrastHolds = new java.util.WeakHashMap<>();

    private final Context context;
    private final NshComponentContext events;
    private final BooleanSupplier night;
    private final Images images;
    /** The display's density and font scale the tabs were made for ({@link #rescale}). */
    private float density, fontScale;
    private final Bar bar;
    private final List<Item> items = new ArrayList<>();
    /** The tabs as the app gave them, {@link #items} made of them. */
    private List<?> tabs;
    private Future<?> iconLoad;
    private int iconGeneration;
    /**
     * The drawn SVG icons of the current tabs, selected ones included, by markup (null: it could not
     * be drawn), all at the icon slot's pixel size: a new list reuses them at once, so a change of a badge or a title
     * does not blank the icons while they are drawn again.
     */
    private Map<String, Bitmap> svgIcons = new HashMap<>();
    private int selected;
    /**
     * {@code labelVisibility} is {@code "hidden"}: the tabs show their icons alone, each indicator centered in its
     * tab, and the title is what TalkBack says for the tab (its content description, as with a title).
     */
    private boolean labelsHidden;
    /** The theme's {@code primary} (null: none): the selected tab's icon, label and indicator. */
    private Integer tint;
    /** The theme's {@code background} (null: none, the system's surface color): the bar's, unless the element has one. */
    private Integer background;
    /**
     * The element's own background color, its {@code class} / {@code style} (ARGB, 0: none): the bar's, over the
     * theme's. The app sets it to the color of the page shown, which can change with it.
     */
    private int elementBackground;
    /** The bottom inset the bar reaches under, in px. */
    private int inset;
    /** The tabs' height, in px: {@link #BAR_DP}, or more for the labels at the font size. */
    private int content;
    private final BottomBarVisibility visibility = new BottomBarVisibility();
    private boolean appliedHidden;

    TabBarComponent(Context context, NshComponentContext events, BooleanSupplier night, Images images) {
        this.context = context;
        this.events = events;
        this.night = night;
        this.images = images;
        this.density = context.getResources().getDisplayMetrics().density;
        this.fontScale = context.getResources().getConfiguration().fontScale;
        this.bar = new Bar(context);
        this.content = px(BAR_DP);
        events.setSize(0, BAR_DP);
    }

    /**
     * Sizes the bar for its labels: with a larger font size (the system's font scale), a label is taller than
     * Material's 64 dp bar leaves it, and the bar grows to keep it whole (64 dp is Material's least height).
     * With the labels hidden the bar keeps that height, the icons centered in it (as Material's unlabeled mode
     * does), so hiding or showing them doesn't move the page above.
     */
    private void fit() {
        // A label down to its text's descent: the font's padding below that is empty, and may reach into the space
        // under the label (at the default size the label then fits Material's 64 dp).
        int labels = 0;
        for (Item item : items) {
            item.label.measure(View.MeasureSpec.UNSPECIFIED, View.MeasureSpec.UNSPECIFIED);
            android.graphics.Paint.FontMetricsInt font = item.label.getPaint().getFontMetricsInt();
            labels = Math.max(labels, item.label.getMeasuredHeight() - (font.bottom - font.descent));
        }
        setContent(Math.max(px(BAR_DP), px(TOP_DP) + px(INDICATOR_H_DP) + px(LABEL_GAP_DP) + labels + px(BOTTOM_DP)));
    }

    /** The tabs' height ({@link #content}, px), reported to the core with the inset below it. */
    private void setContent(int next) {
        if (next == content) return;
        content = next;
        events.setSize(0, (content + inset) / density);
    }

    @Override
    public View view() {
        return bar;
    }

    @Override
    public void setProp(String name, Object value) {
        // `TabBar`'s own props arrive as `$items`, `$selectedIndex` and `$hidden`.
        if (name.startsWith("$")) name = name.substring(1);
        switch (name) {
            case "items":
                tabs = value instanceof List ? (List<?>) value : null;
                setItems(tabs);
                break;
            case "selectedIndex":
                // Removed (or not a whole number): the first tab, the default.
                boolean whole = value instanceof Number && ((Number) value).doubleValue() == ((Number) value).intValue();
                selected = whole ? ((Number) value).intValue() : 0;
                select();
                break;
            case "hidden":
                setHidden(Boolean.TRUE.equals(value));
                break;
            case "labelVisibility":
                // Removed (or a name this backend does not know): visible, the default.
                setLabelsHidden("hidden".equals(value));
                break;
            case "tint":
                setTint(value instanceof String ? argb((String) value) : null);
                break;
            case "background":
                setBackground(value instanceof String ? argb((String) value) : null);
                break;
            default:
                break;
        }
    }

    /** Hides or shows the tabs' labels; the tabs stay. */
    private void setLabelsHidden(boolean value) {
        if (value == labelsHidden) return;
        labelsHidden = value;
        for (Item item : items) item.showLabel();
        fit();
    }

    /** Hides or shows the bar for {@code hidesBottomBarWhenPushed} on the visible stack. */
    void setNavigationHidden(boolean hidden, boolean animated) {
        visibility.setNavigation(hidden);
        apply(animated);
    }

    /** Hides or shows the bar for the app's {@code TabBar.hidden}. */
    private void setHidden(boolean value) {
        visibility.setApp(value);
        apply(false);
    }

    private void apply(boolean animated) {
        boolean next = visibility.hidden();
        if (next == appliedHidden) return;
        appliedHidden = next;
        bar.animate().setListener(null);
        bar.animate().cancel();
        if (!animated || bar.getHeight() == 0) {
            bar.setTranslationY(0);
            bar.setVisibility(next ? View.GONE : View.VISIBLE);
            return;
        }
        if (next) {
            bar.animate()
                    .translationY(bar.getHeight())
                    .setDuration(250)
                    .setInterpolator(new DecelerateInterpolator(1.5f))
                    .setListener(new AnimatorListenerAdapter() {
                        private boolean cancelled;

                        @Override
                        public void onAnimationCancel(Animator animation) {
                            cancelled = true;
                        }

                        @Override
                        public void onAnimationEnd(Animator animation) {
                            if (!cancelled && appliedHidden) {
                                bar.setVisibility(View.GONE);
                                bar.setTranslationY(0);
                            }
                        }
                    })
                    .start();
        } else {
            if (bar.getVisibility() != View.VISIBLE) {
                bar.setTranslationY(bar.getHeight());
                bar.setVisibility(View.VISIBLE);
            }
            bar.animate()
                    .translationY(0)
                    .setDuration(250)
                    .setInterpolator(new DecelerateInterpolator(1.5f))
                    .setListener(null)
                    .start();
        }
    }

    /** The theme's {@code primary} (null: none, the system's colors; transparent is a color). */
    private void setTint(Integer color) {
        if (java.util.Objects.equals(color, tint)) return;
        tint = color;
        paint();
    }

    /** The theme's {@code background} (null: none, the system's surface color). */
    private void setBackground(Integer color) {
        if (java.util.Objects.equals(color, background)) return;
        background = color;
        paint();
    }

    /**
     * The element's background color ({@link ComponentBox#filled}; 0: none). It changes at once, as the page under
     * it does, unless the app gives the element a color transition.
     */
    void setElementBackground(int color) {
        if (color == elementBackground) return;
        elementBackground = color;
        paint();
    }

    /** {@code #RRGGBB} or {@code #RRGGBBAA} (the core's hex) as ARGB; null when it is neither. */
    private static Integer argb(String hex) {
        String digits = hex.startsWith("#") ? hex.substring(1) : hex;
        if (digits.length() != 6 && digits.length() != 8) return null;
        long rgba;
        try {
            rgba = Long.parseLong(digits.length() == 6 ? digits + "ff" : digits, 16);
        } catch (NumberFormatException e) {
            return null;
        }
        return (int) ((rgba >>> 8) | ((rgba & 0xff) << 24));
    }

    private void setItems(List<?> tabs) {
        cancelIconLoad();
        bar.removeAllViews();
        items.clear();
        Map<String, Bitmap> drawn = new HashMap<>();
        // Each SVG not drawn yet, the icon of a tab it fills in once drawn, and that tab.
        List<String> documents = new ArrayList<>();
        List<Consumer<Bitmap>> targets = new ArrayList<>();
        List<Item> owners = new ArrayList<>();
        if (tabs != null) {
            for (int i = 0; i < tabs.size(); i++) {
                Object tab = tabs.get(i);
                Map<?, ?> fields = tab instanceof Map ? (Map<?, ?>) tab : java.util.Collections.emptyMap();
                String selectedSvg = string(fields.get("selectedSvg"));
                String selectedIcon = string(fields.get("selectedIcon"));
                Item item = new Item(context, i, string(fields.get("title")), string(fields.get("icon")),
                        selectedSvg.isEmpty() && selectedIcon.isEmpty() ? null : selectedIcon,
                        fields.get("badge") instanceof String ? (String) fields.get("badge") : null);
                String svg = string(fields.get("svg"));
                if (!svg.isEmpty()) {
                    if (svgIcons.containsKey(svg)) {
                        item.svgIcon = svgIcons.get(svg);
                        drawn.put(svg, item.svgIcon);
                    } else {
                        // Keep the named fallback visible while the SVG is being drawn.
                        documents.add(svg);
                        targets.add(icon -> item.svgIcon = icon);
                        owners.add(item);
                    }
                }
                if (!selectedSvg.isEmpty()) {
                    if (svgIcons.containsKey(selectedSvg)) {
                        item.selectedSvgIcon = svgIcons.get(selectedSvg);
                        drawn.put(selectedSvg, item.selectedSvgIcon);
                    } else {
                        // Its named fallback (else the icon) shows while it is being drawn.
                        documents.add(selectedSvg);
                        targets.add(icon -> item.selectedSvgIcon = icon);
                        owners.add(item);
                    }
                }
                item.showIcon();
                items.add(item);
                bar.addView(item, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1));
            }
        }
        // Only the current tabs' icons are kept.
        svgIcons = drawn;
        paint();
        select();
        fit();
        if (!documents.isEmpty()) {
            int generation = iconGeneration;
            iconLoad = images.loadSvgIcons(documents.toArray(new String[0]), px(ICON_DP), icons -> {
                if (generation != iconGeneration) return;
                iconLoad = null;
                // A tab whose two SVGs both arrive shows them once.
                Set<Item> filled = new LinkedHashSet<>();
                for (int i = 0; i < icons.length; i++) {
                    svgIcons.put(documents.get(i), icons[i]);
                    if (icons[i] != null) {
                        targets.get(i).accept(icons[i]);
                        filled.add(owners.get(i));
                    }
                }
                for (Item item : filled) item.showIcon();
            });
        }
    }

    /**
     * Sizes the bar for the display again when its density or the font scale changed since: the activity keeps its
     * views through both. The tabs are made again for another density, their sizes and drawn icons being pixels.
     */
    private void rescale() {
        float nextDensity = context.getResources().getDisplayMetrics().density;
        float nextScale = context.getResources().getConfiguration().fontScale;
        if (nextDensity == density && nextScale == fontScale) return;
        boolean made = nextDensity != density;
        density = nextDensity;
        fontScale = nextScale;
        if (made) {
            svgIcons.clear();
            setItems(tabs);
            events.setSize(0, (content + inset) / density);
        } else {
            for (Item item : items) item.textSize();
            fit();
        }
    }

    @Override
    public void destroy() {
        cancelIconLoad();
    }

    private void cancelIconLoad() {
        // A worker may already have posted its result for the previous items.
        iconGeneration++;
        if (iconLoad != null) {
            iconLoad.cancel(false);
            iconLoad = null;
        }
    }

    private static String string(Object value) {
        return value instanceof String ? (String) value : "";
    }

    /** Shows the selection: an index past the tabs selects none. */
    private void select() {
        for (Item item : items) item.setSelected(item.index == selected);
    }

    /** The colors of the appearance shown (the app's, else the system's). */
    private void paint() {
        boolean dark = night.getAsBoolean();
        int surface = color(dark ? 0xff211f26 : 0xfff3edf7, dark ? android.R.color.system_neutral1_900 : android.R.color.system_neutral1_50);
        // The element's color, else the theme's, else the system's; the core sends the first two for the appearance
        // shown, again when it changes. The bar stays opaque, as Material's is: with the navigation bar's scrim
        // turned off ({@link Bar#holdContrast}) a see-through bar would leave the navigation bar's buttons over
        // whatever lies behind the window. A translucent color is blended over the one it replaces (a transparent
        // theme color leaves the system's).
        int theme = background != null ? over(background, surface) : surface;
        bar.setBackgroundColor(elementBackground != 0 ? over(elementBackground, theme) : theme);
        for (Item item : items) item.paint(dark);
    }

    /** {@code top} drawn over the opaque {@code bottom} (source over): an opaque color. */
    private static int over(int top, int bottom) {
        int a = top >>> 24;
        int out = 0xff000000;
        for (int shift = 0; shift <= 16; shift += 8) {
            int t = (top >>> shift) & 0xff, b = (bottom >>> shift) & 0xff;
            out |= ((t * a + b * (255 - a) + 127) / 255) << shift;
        }
        return out;
    }

    /**
     * Material 3's color: the system's dynamic one on Android 12 and later
     * ({@code res}), the baseline scheme's ({@code baseline}) before.
     */
    private int color(int baseline, int res) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) return context.getColor(res);
        return baseline;
    }

    private int px(float dp) {
        return Math.round(dp * density);
    }

    /** The bar: the tabs side by side, equally wide. */
    private final class Bar extends LinearLayout {
        private boolean wasNight;
        /** The window whose navigation bar contrast this bar holds off (null: none). */
        private Window held;

        Bar(Context context) {
            super(context);
            setOrientation(HORIZONTAL);
            setGravity(Gravity.TOP);
            wasNight = night.getAsBoolean();
        }

        @Override
        public void setVisibility(int visibility) {
            boolean changed = visibility != getVisibility();
            super.setVisibility(visibility);
            // Its box draws the element's look only while the bar is there ({@link ComponentBox#draw}).
            if (changed && getParent() instanceof View) ((View) getParent()).invalidate();
        }

        @Override
        public WindowInsets onApplyWindowInsets(WindowInsets insets) {
            // The insets it keeps clear of are read as it lays out: one that
            // comes in later (a side navigation bar after a rotation, a
            // switch of the navigation mode) needs another pass.
            requestLayout();
            return super.onApplyWindowInsets(insets);
        }

        @Override
        protected void onLayout(boolean changed, int l, int t, int r, int b) {
            super.onLayout(changed, l, t, r, b);
            if (visibility.hidden() || getVisibility() != View.VISIBLE) return;
            // Reaching the window's bottom, the bar goes under the
            // navigation bar, taller by its inset, as Material's does.
            int bottom = 0, left = 0, right = 0;
            WindowInsets insets = getRootWindowInsets();
            if (insets != null && getRootView() != null) {
                int[] at = laidOutAt();
                int reach = at[1] + getHeight();
                int window = getRootView().getHeight();
                int nav = navigationInset(insets);
                if (nav > 0 && reach >= window - nav) bottom = nav;
                // A navigation bar or display cutout at a side (a phone in
                // landscape): the tabs keep clear of the part of it the bar
                // spans, the bar's background still reaches under it.
                int[] sides = sideInsets(insets);
                left = Math.max(0, sides[0] - at[0]);
                right = Math.max(0, sides[1] - (getRootView().getWidth() - at[0] - getWidth()));
            }
            if (bottom != inset) {
                inset = bottom;
                events.setSize(0, (content + inset) / density);
            }
            Activity activity = bottom > 0 ? SystemUi.activity(getContext()) : null;
            holdContrast(activity != null ? activity.getWindow() : null);
            if (left != getPaddingLeft() || right != getPaddingRight() || inset != getPaddingBottom()) {
                setPadding(left, 0, right, inset);
                // The tabs were just laid out with the old padding: once more.
                post(this::requestLayout);
            }
        }

        /**
         * Where the layout puts the bar in its window (px: x, y): its frame and its ancestors', without their
         * translations or other transforms. The insets are read only as the bar lays out, and moving a view does not
         * lay it out again: measured from where it is drawn ({@code getLocationInWindow}), a bar that lays out while
         * it slides in, or while a screen that holds it is pushed aside (a side drawer moving the content a screen
         * width over), would keep the insets of that moment once the move ends: no bottom inset, or a side padding as
         * wide as the bar, which leaves the tabs no room.
         */
        private int[] laidOutAt() {
            int x = 0, y = 0;
            View view = this;
            while (true) {
                x += view.getLeft();
                y += view.getTop();
                if (!(view.getParent() instanceof View)) break;
                view = (View) view.getParent();
                x -= view.getScrollX();
                y -= view.getScrollY();
            }
            return new int[] {x, y};
        }

        @Override
        protected void onDetachedFromWindow() {
            super.onDetachedFromWindow();
            holdContrast(null);
        }

        /**
         * Turns off the navigation bar contrast of {@code window} while the bar reaches under its navigation bar
         * (null: of none). With three-button navigation the system lays a translucent scrim over a transparent
         * navigation bar (API 29+, {@code isNavigationBarContrastEnforced}), which over the bar is a band of another
         * color across its bottom: the bar is what shows under the buttons, whose color follows the appearance, as
         * Material's bar has it. Gesture navigation has no scrim either way. Hidden (the app's {@code hidden}, or a
         * pushed screen's {@code hidesBottomBarWhenPushed}) the bar keeps it: the navigation bar does not change its
         * look in the middle of a transition.
         */
        void holdContrast(Window window) {
            if (Build.VERSION.SDK_INT < 29 || window == held) return;
            if (held != null) {
                int[] hold = contrastHolds.get(held);
                if (hold != null && --hold[0] == 0) {
                    contrastHolds.remove(held);
                    held.setNavigationBarContrastEnforced(hold[1] != 0);
                }
            }
            held = window;
            if (window != null) {
                int[] hold = contrastHolds.get(window);
                if (hold == null) {
                    hold = new int[] {0, window.isNavigationBarContrastEnforced() ? 1 : 0};
                    contrastHolds.put(window, hold);
                    window.setNavigationBarContrastEnforced(false);
                }
                hold[0]++;
            }
        }

        /** A bar out of the window (on a covered page) misses configuration changes: one coming back catches up. */
        @Override
        protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            rescale();
        }

        @Override
        protected void onConfigurationChanged(Configuration config) {
            super.onConfigurationChanged(config);
            appearanceChanged();
            rescale();
        }

        @Override
        public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            // A tab list: one row of the tabs.
            info.setCollectionInfo(AccessibilityNodeInfo.CollectionInfo.obtain(1, items.size(), false));
        }

        /** The appearance shown changed (the system's, or the app's). */
        void appearanceChanged() {
            boolean now = night.getAsBoolean();
            if (now == wasNight) return;
            wasNight = now;
            paint();
        }
    }

    /** The navigation bar at the window's bottom (px), by the window's root {@code insets}: without the keyboard. */
    private static int navigationInset(WindowInsets insets) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Insets nav = insets.getInsets(WindowInsets.Type.navigationBars());
            return nav.bottom;
        }
        return SafeInsets.navigationBar(insets.getSystemWindowInsetBottom(), insets.getStableInsetBottom());
    }

    /** The navigation bar and display cutout at the window's sides (px: left, right). */
    private static int[] sideInsets(WindowInsets insets) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Insets sides = insets.getInsets(WindowInsets.Type.navigationBars() | WindowInsets.Type.displayCutout());
            return new int[] {sides.left, sides.right};
        }
        return new int[] {insets.getSystemWindowInsetLeft(), insets.getSystemWindowInsetRight()};
    }

    /** The app's appearance changed: the bar follows it. */
    void appearanceChanged() {
        bar.appearanceChanged();
    }

    /** One tab: its icon in the active indicator, its label below. */
    /**
     * What TalkBack says for a badge: its text, or for a badge with no text
     * the system's own words for it ("New notification", Material's
     * numberless badge's, in the device's language; not in the public
     * resources). Null for none.
     */
    private static String spokenBadge(String text) {
        if (text == null) return null;
        if (!text.isEmpty()) return text;
        android.content.res.Resources system = android.content.res.Resources.getSystem();
        int words = system.getIdentifier("notification_hidden_text", "string", "android");
        return words != 0 ? system.getString(words) : null;
    }

    private final class Item extends LinearLayout {
        final int index;
        final FrameLayout indicator;
        final ImageView icon;
        final TextView label;
        /** Its badge, null when it has none. */
        final TextView badge;
        final GradientDrawable pill = new GradientDrawable();
        final GradientDrawable badgePill = new GradientDrawable();
        final String iconName;
        /**
         * The selected state's drawable name ("" for none), or null when the tab has no selected icon and keeps
         * {@link #iconName} for both states.
         */
        final String selectedIconName;
        /** The drawn SVGs of either state, null while there is none (the named one shows). */
        Bitmap svgIcon;
        Bitmap selectedSvgIcon;

        Item(Context context, int index, String title, String iconName, String selectedIconName, String badgeText) {
            super(context);
            this.index = index;
            this.iconName = iconName;
            this.selectedIconName = selectedIconName;
            setOrientation(VERTICAL);
            setGravity(Gravity.CENTER_HORIZONTAL);
            setPadding(0, px(TOP_DP), 0, px(BOTTOM_DP));
            setClickable(true);
            setFocusable(true);
            // TalkBack says the badge with the title, as VoiceOver reads iOS's
            // badge with the tab.
            String spoken = spokenBadge(badgeText);
            setContentDescription(spoken != null ? title + ", " + spoken : title);
            setOnClickListener(v -> {
                // The bar shows the choice at once, as the system's does;
                // the app follows it with `selectedIndex`.
                selected = this.index;
                select();
                events.emit("change", this.index);
            });

            pill.setCornerRadius(px(INDICATOR_H_DP / 2));
            indicator = new FrameLayout(context);
            icon = new ImageView(context);
            icon.setScaleType(ImageView.ScaleType.FIT_CENTER);
            indicator.addView(icon, new FrameLayout.LayoutParams(px(ICON_DP), px(ICON_DP), Gravity.CENTER));
            addView(indicator, new LayoutParams(px(INDICATOR_W_DP), px(INDICATOR_H_DP)));

            // Material 3's badges over the icon's top end: an empty text is
            // the small badge (a dot at the icon's corner), any other the
            // large one (a pill with the text from the icon's middle, cut
            // with an ellipsis where the indicator ends).
            if (badgeText != null) {
                badge = new TextView(context);
                badge.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
                badge.setBackground(badgePill);
                FrameLayout.LayoutParams at;
                if (badgeText.isEmpty()) {
                    badgePill.setCornerRadius(px(DOT_DP / 2));
                    at = new FrameLayout.LayoutParams(px(DOT_DP), px(DOT_DP), Gravity.TOP | Gravity.START);
                    at.setMarginStart(px((INDICATOR_W_DP + ICON_DP) / 2 - DOT_DP));
                    at.topMargin = px((INDICATOR_H_DP - ICON_DP) / 2);
                } else {
                    badge.setText(badgeText);
                    // Text with no letters ("99+") reads left to right in RTL instead of "+99"; a badge that
                    // starts with a letter of an RTL script keeps reading right to left.
                    badge.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG_LTR);
                    badge.setSingleLine(true);
                    badge.setEllipsize(android.text.TextUtils.TruncateAt.END);
                    badge.setGravity(Gravity.CENTER);
                    badge.setTextSize(TypedValue.COMPLEX_UNIT_SP, BADGE_SP);
                    badge.setTypeface(TextLayouts.weighted(Typeface.DEFAULT, 500, false, 500, false));
                    badge.setIncludeFontPadding(false);
                    badge.setMinWidth(px(BADGE_DP));
                    badge.setMaxWidth(px(INDICATOR_W_DP / 2));
                    badge.setPadding(px(4), 0, px(4), 0);
                    badgePill.setCornerRadius(px(BADGE_DP / 2));
                    at = new FrameLayout.LayoutParams(
                            ViewGroup.LayoutParams.WRAP_CONTENT, px(BADGE_DP), Gravity.TOP | Gravity.START);
                    at.setMarginStart(px(INDICATOR_W_DP / 2));
                    at.topMargin = px(2);
                }
                indicator.addView(badge, at);
            } else {
                badge = null;
            }

            label = new TextView(context);
            label.setText(title);
            label.setSingleLine(true);
            label.setEllipsize(android.text.TextUtils.TruncateAt.END);
            label.setGravity(Gravity.CENTER);
            label.setTextSize(TypedValue.COMPLEX_UNIT_SP, LABEL_SP);
            label.setTypeface(TextLayouts.weighted(Typeface.DEFAULT, 400, false, 500, false));
            LayoutParams lp = new LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            lp.topMargin = px(LABEL_GAP_DP);
            addView(label, lp);
            showLabel();
        }

        /**
         * Shows its label under the indicator, or with the labels hidden leaves the indicator alone in the middle of
         * the tab. The content description keeps the title either way.
         */
        void showLabel() {
            label.setVisibility(labelsHidden ? View.GONE : View.VISIBLE);
            setGravity(labelsHidden ? Gravity.CENTER : Gravity.CENTER_HORIZONTAL);
        }

        /**
         * Shows its icon, and with a selected icon both as one drawable that picks by the selected state, which the
         * tab passes down to its views ({@link #setSelected}): the selection changes the icon with no new items.
         * A selected icon that is not there yet (its SVG being drawn with no named fallback) or cannot be found
         * leaves the icon for both states.
         */
        void showIcon() {
            if (selectedIconName == null) {
                if (svgIcon != null) {
                    icon.setImageBitmap(svgIcon);
                } else {
                    icon.setImageDrawable(drawable(getContext(), iconName));
                }
                return;
            }
            Drawable normal = svgIcon != null
                    ? new BitmapDrawable(getResources(), svgIcon)
                    : drawable(getContext(), iconName);
            Drawable on = selectedSvgIcon != null
                    ? new BitmapDrawable(getResources(), selectedSvgIcon)
                    : drawable(getContext(), selectedIconName);
            if (on == null) {
                icon.setImageDrawable(normal);
                return;
            }
            StateListDrawable states = new StateListDrawable();
            states.addState(new int[] {android.R.attr.state_selected}, on);
            if (normal != null) states.addState(android.util.StateSet.WILD_CARD, normal);
            icon.setImageDrawable(states);
        }

        /**
         * Sizes its text again: a size in sp is resolved when it is set, and
         * the activity keeps its views through a change of the font scale.
         */
        void textSize() {
            label.setTextSize(TypedValue.COMPLEX_UNIT_SP, LABEL_SP);
            if (badge != null && badge.length() > 0) badge.setTextSize(TypedValue.COMPLEX_UNIT_SP, BADGE_SP);
        }

        @Override
        public void setSelected(boolean on) {
            super.setSelected(on);
            indicator.setBackground(on ? pill : null);
            paint(night.getAsBoolean());
        }

        void paint(boolean dark) {
            boolean on = isSelected();
            // The theme's primary: the selected icon and label in it, over
            // an indicator of it at Material's state-layer opacity (12%).
            pill.setColor(tint != null
                    ? (tint & 0x00ffffff) | (((tint >>> 24) * 0x1f / 0xff) << 24)
                    : color(dark ? 0xff4a4458 : 0xffe8def8, dark ? android.R.color.system_accent2_700 : android.R.color.system_accent2_100));
            int iconColor = on
                    ? (tint != null ? tint : color(dark ? 0xffe8def8 : 0xff1d192b, dark ? android.R.color.system_accent2_100 : android.R.color.system_accent2_900))
                    : color(dark ? 0xffcac4d0 : 0xff49454f, dark ? android.R.color.system_neutral2_200 : android.R.color.system_neutral2_700);
            int labelColor = on
                    ? (tint != null ? tint : color(dark ? 0xffe6e0e9 : 0xff1d1b20, dark ? android.R.color.system_neutral1_100 : android.R.color.system_neutral1_900))
                    : iconColor;
            icon.setImageTintList(ColorStateList.valueOf(iconColor));
            label.setTextColor(labelColor);
            if (badge != null) {
                // Material 3's error and on-error colors.
                badgePill.setColor(dark ? 0xfff2b8b5 : 0xffb3261e);
                badge.setTextColor(dark ? 0xff601410 : 0xffffffff);
            }
            // The press ripple, bounded by the indicator's pill.
            int ripple = (iconColor & 0x00ffffff) | 0x1f000000;
            indicator.setForeground(new Ripple(ColorStateList.valueOf(ripple), null, pill.getConstantState().newDrawable()));
        }

        @Override
        public void onInitializeAccessibilityNodeInfo(AccessibilityNodeInfo info) {
            super.onInitializeAccessibilityNodeInfo(info);
            // A tab of a tab list, "Tab 2 of 3", selected or not.
            info.setClassName("android.widget.TabWidget");
            info.setCollectionItemInfo(AccessibilityNodeInfo.CollectionItemInfo.obtain(0, 1, index, 1, false, isSelected()));
            info.setSelected(isSelected());
        }
    }

    /**
     * Icon {@code name}: a drawable of the app ({@code res/drawable/<name>}),
     * or the system's with an {@code android:} prefix.
     */
    private static Drawable drawable(Context context, String name) {
        if (name.isEmpty()) return null;
        String pkg = context.getPackageName();
        if (name.startsWith("android:")) {
            pkg = "android";
            name = name.substring("android:".length());
        }
        int id = context.getResources().getIdentifier(name, "drawable", pkg);
        if (id == 0) {
            if (logged.add(name)) android.util.Log.w("nsh", "TabBar: no drawable is named `" + name + "`");
            return null;
        }
        try {
            return context.getDrawable(id);
        } catch (RuntimeException e) {
            return null;
        }
    }

    private static final java.util.Set<String> logged = java.util.Collections.synchronizedSet(new java.util.HashSet<>());
}
