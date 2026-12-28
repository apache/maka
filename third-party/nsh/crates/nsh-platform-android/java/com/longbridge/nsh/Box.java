package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Path;
import android.graphics.Rect;
import android.os.Build;
import android.text.InputType;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.VelocityTracker;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.HorizontalScrollView;
import android.widget.ScrollView;

/**
 * A container positioning its children at the frames the core computed
 * (no Android layout pass decides anything). Hosts `<view>`, list cells and
 * the root. Children may draw outside (shadows): clipping is explicit.
 *
 * Touch handling follows React Native: `onPressIn` when a finger lands
 * (after a short delay inside scroll views, which may take the touch for a
 * scroll), `onPressOut` when it lifts or leaves, `onLongPress`, `onPress`;
 * drags drive `pan` values; two fingers drive `pinch` / `rotation`.
 */
@SuppressLint("ViewConstructor")
class Box extends ViewGroup implements Node, NshView.ShaderFrames {
    final Mounter mounter;
    final int id;
    /** The events it listens to, kinds below 64 ({@link Mounter#wants} has all). */
    long events;
    final Decor decor = new Decor();

    /** Explicit custom IME composition state while this view listens with `onTextInput`. */
    private boolean customComposing;
    private String customComposed = "";

    boolean wantsTextInput() {
        return !contentWrapper && mounter.wants(id, Native.TEXT_INPUT);
    }

    @Override
    public boolean onKeyDown(int keyCode, KeyEvent event) {
        if (wantsTextInput()
                && !customComposing
                && !event.isCtrlPressed()
                && !event.isAltPressed()
                && !event.isMetaPressed()) {
            int ch = event.getUnicodeChar(event.getMetaState());
            if (ch != 0
                    && (ch & KeyCharacterMap.COMBINING_ACCENT) == 0
                    && !Character.isISOControl(ch)
                    && Character.isValidCodePoint(ch)) {
                commitCustomText(new String(Character.toChars(ch)));
                return true;
            }
        }
        return super.onKeyDown(keyCode, event);
    }

    boolean isCustomComposing() {
        return customComposing;
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return wantsTextInput() || super.onCheckIsTextEditor();
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
        if (!wantsTextInput()) return null;
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT;
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN;
        return new CustomTextInputConnection(this);
    }

    @Override
    protected void onFocusChanged(boolean gainFocus, int direction, Rect previouslyFocusedRect) {
        // Before the system hears of the loss: it finishes the composition, which would commit it.
        if (!gainFocus) cancelCustomComposition();
        super.onFocusChanged(gainFocus, direction, previouslyFocusedRect);
        if (gainFocus && wantsTextInput()) {
            InputMethodManager imm = (InputMethodManager)
                    getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.restartInput(this);
                imm.showSoftInput(this, 0);
            }
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasWindowFocus) {
        if (!hasWindowFocus) cancelCustomComposition();
        super.onWindowFocusChanged(hasWindowFocus);
    }

    void textInputEventsChanged(boolean nowWants) {
        if (!nowWants) {
            cancelCustomComposition();
        }
        if (isFocused()) {
            InputMethodManager imm = (InputMethodManager)
                    getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.restartInput(this);
                if (nowWants) imm.showSoftInput(this, 0);
            }
        }
    }

    void setCustomComposition(String text) {
        boolean now = !text.isEmpty();
        if (now == customComposing && text.equals(customComposed)) return;
        customComposing = now;
        customComposed = now ? text : "";
        sendCustomComposition(now, customComposed);
    }

    void commitCustomText(String text) {
        boolean wasComposing = customComposing;
        customComposing = false;
        customComposed = "";
        if (!text.isEmpty() && mounter.wants(id, Native.TEXT_INPUT)) {
            mounter.eventMap(id, Native.TEXT_INPUT, new String[] {"text"}, new Object[] {text});
        }
        if (wasComposing) {
            sendCustomComposition(false, "");
        }
    }

    void cancelCustomComposition() {
        if (!customComposing) return;
        customComposing = false;
        customComposed = "";
        sendCustomComposition(false, "");
    }

    private void sendCustomComposition(boolean composing, String text) {
        if (mounter.wants(id, Native.COMPOSITION_CHANGE)) {
            mounter.eventMap(id, Native.COMPOSITION_CHANGE, new String[] {"composing", "text"},
                    new Object[] {composing, text});
        }
    }

    private final class CustomTextInputConnection extends BaseInputConnection {
        CustomTextInputConnection(Box target) {
            super(target, false);
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            if (!wantsTextInput()) return false;
            setCustomComposition(text == null ? "" : text.toString());
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            if (!wantsTextInput()) return false;
            commitCustomText(text == null ? "" : text.toString());
            return true;
        }

        @Override
        public boolean finishComposingText() {
            // The composed text stays, as an EditText keeps it. What cancels a composition
            // forgets its text first, so this commits nothing then.
            commitCustomText(customComposed);
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            if (customComposing) return false;
            if (beforeLength > 0 && afterLength == 0) {
                sendKeyEvent(new KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL));
                sendKeyEvent(new KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_DEL));
                return true;
            }
            return super.deleteSurroundingText(beforeLength, afterLength);
        }

        @Override
        public void closeConnection() {
            cancelCustomComposition();
            super.closeConnection();
        }
    }

    /** An outer box shadow or outline draws outside the bounds, and compositing the
     * view at alpha < 1 into the bounds-clipped offscreen buffer would cut
     * it; such a view reports no overlapping rendering, so the alpha
     * applies per draw op and the decoration fades with the content. */
    @Override
    public boolean hasOverlappingRendering() {
        if (decor.hasOuterShadows() || decor.hasVisibleOutline()) return false;
        if (getClass() == Box.class
                && getChildCount() == 0
                && !hasShader()
                && getForeground() == null
                && (getBackground() == null || getBackground() == decor)
                && decor.hasSingleDecoration()) {
            return false;
        }
        return true;
    }

    /** An animated frame's report goes no further ({@link Mounter#animating}). */
    @Override
    public void notifySubtreeAccessibilityStateChanged(View child, View source, int changeType) {
        if (!mounter.holdsReport(source)) super.notifySubtreeAccessibilityStateChanged(child, source, changeType);
    }

    /**
     * While its animated transform is set, none: the box reports the change itself, to its
     * parent, which holds it ({@link Mounter#animating}). A box with children that is not
     * important for accessibility would report through the nearest ancestor that is, maybe
     * the host, whose parent is not NSH's.
     */
    @Override
    public ViewParent getParentForAccessibility() {
        if (mounter.animating == this) return null;
        ScrollBox scroll = rowsScroll();
        return scroll != null ? scroll.scroller() : super.getParentForAccessibility();
    }

    /**
     * It draws a table's rows and takes no pointer: a scroll view over it takes the presses and scrolls them
     * ({@code DataTable}'s body). For services the rows are in that scroll view ({@link #rowsScroll}): TalkBack scrolls
     * a scroll view to its end before it goes on to what is beside it, so it reached none but the last rows.
     */
    boolean rowsLayer;

    /** It is dragged sideways where the system would go back (a slider's thumb at the edge of the screen). */
    private boolean keepsEdgeSwipe;

    void setKeepsEdgeSwipe(boolean keeps) {
        if (keeps == keepsEdgeSwipe) return;
        keepsEdgeSwipe = keeps;
        excludeEdgeSwipe();
    }

    /**
     * Has the system's back gesture leave the touches on this box to it, as {@code SeekBar} does for its thumb. The
     * system follows the box as it moves; it has to know before the finger goes down, so a responder's grant is late.
     */
    private void excludeEdgeSwipe() {
        if (Build.VERSION.SDK_INT < 29) return;
        setSystemGestureExclusionRects(keepsEdgeSwipe
                ? java.util.Collections.singletonList(new Rect(0, 0, getWidth(), getHeight()))
                : java.util.Collections.emptyList());
    }

    /** The scroll view beside this box that scrolls its rows, or null. */
    ScrollBox rowsScroll() {
        if (!rowsLayer || !(getParent() instanceof ViewGroup)) return null;
        ViewGroup parent = (ViewGroup) getParent();
        for (int i = parent.indexOfChild(this) + 1; i < parent.getChildCount(); i++) {
            View v = parent.getChildAt(i);
            if (v instanceof ScrollBox && !((ScrollBox) v).horizontal()) return (ScrollBox) v;
        }
        return null;
    }

    /** Whether hover {@code e} is a finger's: a screen reader's touch exploration, no mouse or pen. */
    static boolean explores(MotionEvent e) {
        return e.isFromSource(android.view.InputDevice.SOURCE_TOUCHSCREEN)
                && e.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER;
    }

    boolean clip;
    /** Whether its style clips its children ({@link #clip} also does while a shared element's move runs). */
    private boolean styleClip;
    /**
     * A shared element's move its children follow ({@link #follow}), or null: they clip to its moving
     * bounds, and with {@link #followScale} are drawn scaled from {@link #followWidth} by
     * {@link #followHeight} (px, the size they are laid out at) to its current size.
     */
    private android.animation.Animator followMove;
    private boolean followScale;
    private float followWidth, followHeight;
    /** 0 auto, 1 none, 2 box-none, 3 box-only. */
    int pointerEvents;
    /** Opacity factor while pressed, or NaN. */
    /** Pan axis lock: 0 free, 1 horizontal, 2 vertical. */
    int panAxis;
    boolean sheetScrollHandoff;
    boolean pinchable, rotatable;
    /**
     * The area descendants cover outside the bounds (px, own coordinates;
     * `MountItem::Overflow`), or null: touches there go to the children.
     */
    android.graphics.RectF overflow;
    /** The child taking the current gesture where ViewGroup would not deliver it (outside its bounds). */
    private View overflowTarget;
    /** Children go here while the box both clips and casts a shadow. */
    private Box content;
    /**
     * True on a wrapper a split created (another box's {@link #content}): it
     * only draws and clips. The event messages update the view the mounter
     * maps the shared id to (the outer box), so a wrapper handling a touch
     * itself would consume it with an empty event mask and dispatch nothing;
     * its frame is the outer box's, so every touch it would take is the
     * outer box's to take.
     */
    private boolean contentWrapper;
    private Path clipPath;

    private Path clipPath() {
        if (clipPath == null) clipPath = new Path();
        return clipPath;
    }
    /** Whether a shader draws its box (`SHADER`; libnsh renders it). */
    private boolean shader;
    /**
     * What it draws (`nsh_core::shader::ShaderRole`): {@link #FILL} under the
     * children, {@link #EFFECT} through them, {@link #TRANSITION} changing them,
     * {@link #SCREEN} and {@link #SCREEN_TRANSITION} the same over the whole
     * `NshView` (this box has no size then).
     */
    private int shaderRole;
    static final int FILL = 0, EFFECT = 1, TRANSITION = 2, SCREEN = 3, SCREEN_TRANSITION = 4;
    /** The pictures it reads, bit `nsh_core::shader::ShaderInput::index`. */
    private int shaderInputs;
    static final int CONTENT = 0, BACKDROP = 1, FROM = 2, TO = 3;
    /** Its frame shows instead of the children (or the surface). */
    private boolean replaced;
    /** How far its frames reach beyond the box, px. */
    private int shaderOverflow;
    /** The children changed since their picture was taken. */
    private boolean stale;
    /** Until when (`uptimeMillis`) a transition started here runs. */
    private long transitionEnd;
    private Pictures pictures, backdropPictures;
    /** Whether what lies behind it changed since its backdrop was pictured (null until it reads one). */
    private BackdropWatch backdropWatch;
    /** What showed when a transition started, shown until its first frame comes. */
    private Bitmap fromBitmap;
    private final android.view.ViewTreeObserver.OnPreDrawListener picturing = () -> {
        takePictures();
        return true;
    };
    private boolean watching;
    /** The shader's last frame, reused while its size stays. */
    private Bitmap shaderBitmap;
    /**
     * A fill shader's frames, presented by libnsh straight into this view's
     * `SurfaceTexture` (no read-back): the first child, under the others,
     * clipped to the box's shape ({@link #drawChild}). Null for the other
     * roles, which keep reading frames back.
     */
    private android.view.TextureView shaderTexture;
    /** The `Surface` of {@link #shaderTexture}'s texture, handed to libnsh. */
    private android.view.Surface shaderSurface;
    /**
     * A GPU view's frames, presented by libnsh's render thread straight into
     * this view's `SurfaceTexture`: the first child, under the others, the
     * box's size, clipped to its shape ({@link #drawChild}).
     */
    private android.view.TextureView gpuTexture;
    /** The `Surface` of {@link #gpuTexture}'s texture, handed to libnsh. */
    private android.view.Surface gpuSurface;
    private Path shaderPath;
    private Rect shaderBounds;
    private android.graphics.Paint shaderPaint;

    private Path shaderPath() {
        if (shaderPath == null) shaderPath = new Path();
        return shaderPath;
    }

    private Rect shaderBounds() {
        if (shaderBounds == null) shaderBounds = new Rect();
        return shaderBounds;
    }

    private android.graphics.Paint shaderPaint() {
        if (shaderPaint == null) {
            shaderPaint = new android.graphics.Paint(android.graphics.Paint.FILTER_BITMAP_FLAG);
        }
        return shaderPaint;
    }

    Box(Context context, Mounter mounter, int id) {
        super(context);
        this.mounter = mounter;
        this.id = id;
        setClipChildren(false);
        setClipToPadding(false);
        decor.decorate(this);
        setWillNotDraw(false);
    }

    @Override
    public int nodeId() {
        return id;
    }

    /** Where children are added. */
    ViewGroup container() {
        return content != null ? content : this;
    }

    /**
     * Assistive technologies see only a child component that stands for its
     * siblings ({@link MenuButtonComponent}'s button over the app's content,
     * as iOS's {@code accessibilityElements}): the content under it is drawn,
     * not read twice. The siblings keep their own accessibility settings,
     * which {@link A11y} owns.
     */
    @Override
    public void addChildrenForAccessibility(java.util.ArrayList<View> out) {
        if (content == null) {
            for (int i = 0; i < getChildCount(); i++) {
                View c = getChildAt(i);
                if (c instanceof ComponentBox && ((ComponentBox) c).component instanceof MenuButtonComponent) {
                    c.addChildrenForAccessibility(out);
                    return;
                }
            }
        }
        int first = out.size();
        super.addChildrenForAccessibility(out);
        // Read in the scroll view that scrolls them, not beside it.
        for (int i = out.size() - 1; i >= first; i--) {
            View v = out.get(i);
            if (v instanceof Box && v.getParent() == container() && ((Box) v).rowsScroll() != null) out.remove(i);
        }
    }

    /** Frame of a child, in px, relative to its parent. Margin layout params,
     * so frame layouts (screens, modals) can host core-placed views. */
    static final class Frame extends ViewGroup.MarginLayoutParams {
        int left, top, right, bottom;
        /** The layout animation moving the view, if any, and where it ends: the frame the layout gave it. */
        android.animation.Animator mover;
        int toTop, toBottom;

        Frame() {
            super(0, 0);
        }
    }

    static Frame frame(View v) {
        ViewGroup.LayoutParams p = v.getLayoutParams();
        if (p instanceof Frame) return (Frame) p;
        Frame f = new Frame();
        v.setLayoutParams(f);
        return f;
    }

    /** Places `v` at its frame right away (no layout pass). */
    static void place(View v) {
        Frame f = frame(v);
        int w = f.right - f.left, h = f.bottom - f.top;
        f.width = w;
        f.height = h;
        v.measure(MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY));
        layOut(v, f);
    }

    @Override
    protected void onMeasure(int widthSpec, int heightSpec) {
        setMeasuredDimension(MeasureSpec.getSize(widthSpec), MeasureSpec.getSize(heightSpec));
        for (int i = 0; i < getChildCount(); i++) {
            View child = getChildAt(i);
            if (child == content) {
                child.measure(widthSpec, heightSpec);
                continue;
            }
            if (child == gpuTexture) {
                child.measure(MeasureSpec.makeMeasureSpec(getMeasuredWidth(), MeasureSpec.EXACTLY),
                        MeasureSpec.makeMeasureSpec(getMeasuredHeight(), MeasureSpec.EXACTLY));
                continue;
            }
            if (child == shaderTexture) {
                int m = shaderOverflow;
                child.measure(MeasureSpec.makeMeasureSpec(getMeasuredWidth() + 2 * m, MeasureSpec.EXACTLY),
                        MeasureSpec.makeMeasureSpec(getMeasuredHeight() + 2 * m, MeasureSpec.EXACTLY));
                continue;
            }
            Frame f = frame(child);
            child.measure(MeasureSpec.makeMeasureSpec(f.right - f.left, MeasureSpec.EXACTLY),
                    MeasureSpec.makeMeasureSpec(f.bottom - f.top, MeasureSpec.EXACTLY));
        }
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        for (int i = 0; i < getChildCount(); i++) {
            View child = getChildAt(i);
            if (child == content) {
                child.layout(0, 0, r - l, b - t);
                continue;
            }
            if (child == gpuTexture) {
                child.layout(0, 0, r - l, b - t);
                continue;
            }
            if (child == shaderTexture) {
                int m = shaderOverflow;
                child.layout(-m, -m, r - l + m, b - t + m);
                continue;
            }
            layOut(child, frame(child));
        }
        // A layout under it may have put drawing in a piece a child was left out of, reporting nothing on the way
        // (an empty box, or views not in a window yet, invalidate nothing): its pieces record anew.
        if (skippedAny) invalidate();
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
        super.onSizeChanged(w, h, oldw, oldh);
        if (keepsEdgeSwipe) excludeEdgeSwipe();
        invalidateOutline();
        decor.applyPivot(this);
        if (content != null) content.layout(0, 0, w, h);
        if (shader && !screen()) {
            shaderSize();
            stale = true;
            backdropChanged();
        }
    }

    // --- Shaders -----------------------------------------------------------------

    /**
     * A shader draws (or no longer does): its `role`, how far it reaches
     * beyond the box (`overflow`, points) and the pictures it reads
     * (`inputs`).
     */
    void setShader(boolean on, int role, float overflow, int inputs) {
        int oldOverflow = shaderOverflow;
        shader = on;
        shaderRole = on ? role : FILL;
        shaderInputs = on ? inputs : 0;
        shaderOverflow = Math.round(Math.max(0, overflow) * mounter.density);
        stale = true;
        backdropChanged();
        // A screen shader draws over the surface while it is in the window;
        // one not in it yet takes the surface once attached.
        if (on && screen()) {
            if (isAttachedToWindow()) takeScreen();
        } else {
            giveUpScreen();
        }
        windowShader(on && shaderRole == FILL);
        if (shaderTexture != null && shaderOverflow != oldOverflow) requestLayout();
        if (on) {
            shaderSize();
        } else {
            shaderBitmap = null;
            replaced = false;
            transitionEnd = 0;
            fromBitmap = null;
            if (pictures != null) pictures.release();
            if (backdropPictures != null) backdropPictures.release();
            pictures = backdropPictures = null;
            shown().invalidate();
        }
        watch();
    }

    /**
     * Shows a fill shader's frames on a `TextureView` under the children
     * (`on`), or stops: libnsh renders them into its `Surface` once it is
     * available, and reads them back until then (and where it cannot).
     */
    private void windowShader(boolean on) {
        if (on == (shaderTexture != null)) return;
        if (!on) {
            android.view.TextureView t = shaderTexture;
            shaderTexture = null;
            // Detaching destroys its texture: libnsh lets go of the surface first.
            releaseShaderSurface();
            removeView(t);
            return;
        }
        if (!isHardwareAccelerated() && isAttachedToWindow()) return;
        android.view.TextureView t = new android.view.TextureView(getContext());
        t.setOpaque(false);
        t.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        t.setSurfaceTextureListener(new android.view.TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(android.graphics.SurfaceTexture st, int w, int h) {
                if (shaderTexture != t) return;
                long handle = mounter.handle();
                if (handle == 0) return;
                shaderSurface = new android.view.Surface(st);
                if (Native.shaderWindow(handle, id, shaderSurface)) {
                    // The frame read back so far goes: the texture shows them now.
                    shaderBitmap = null;
                    invalidate();
                    mounter.host.requestFrames();
                } else {
                    shaderSurface.release();
                    shaderSurface = null;
                }
            }

            @Override
            public void onSurfaceTextureSizeChanged(android.graphics.SurfaceTexture st, int w, int h) {}

            @Override
            public boolean onSurfaceTextureDestroyed(android.graphics.SurfaceTexture st) {
                if (shaderTexture == t || shaderSurface != null) releaseShaderSurface();
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(android.graphics.SurfaceTexture st) {}
        });
        shaderTexture = t;
        addView(t, 0);
    }

    /** libnsh stops presenting into {@link #shaderSurface}, which is released. */
    private void releaseShaderSurface() {
        if (shaderSurface == null) return;
        long handle = mounter.handle();
        if (handle != 0) {
            Native.shaderWindow(handle, id, null);
            mounter.host.requestFrames();
        }
        shaderSurface.release();
        shaderSurface = null;
    }

    // --- GPU views ---------------------------------------------------------------

    /**
     * The box is a GPU view (`on`) or no longer one: libnsh's render thread
     * presents its frames to a `TextureView` under the children once its
     * texture is available, and to none while it has none.
     */
    void setGpuView(boolean on) {
        if (on == (gpuTexture != null)) return;
        if (!on) {
            android.view.TextureView t = gpuTexture;
            gpuTexture = null;
            // Detaching destroys its texture: libnsh lets go of the window first.
            releaseGpuSurface();
            removeView(t);
            return;
        }
        if (!isHardwareAccelerated() && isAttachedToWindow()) {
            android.util.Log.w("nsh", "GPU view " + id + ": the window has no hardware acceleration; it draws nothing");
            return;
        }
        android.view.TextureView t = new android.view.TextureView(getContext());
        t.setOpaque(false);
        t.setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
        t.setSurfaceTextureListener(new android.view.TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(android.graphics.SurfaceTexture st, int w, int h) {
                // Also after Android destroyed the last one (the app went to
                // the background, the box left the window): the new window
                // shows a frame at once.
                if (gpuTexture != t) return;
                long handle = mounter.handle();
                if (handle == 0) return;
                releaseGpuSurface();
                gpuSurface = new android.view.Surface(st);
                if (Native.gpuWindow(handle, id, gpuSurface, w, h)) mounter.host.requestFrames();
            }

            @Override
            public void onSurfaceTextureSizeChanged(android.graphics.SurfaceTexture st, int w, int h) {
                if (gpuTexture != t) return;
                long handle = mounter.handle();
                if (handle != 0 && Native.gpuSize(handle, id, w, h)) mounter.host.requestFrames();
            }

            @Override
            public boolean onSurfaceTextureDestroyed(android.graphics.SurfaceTexture st) {
                // libnsh lets go of the window before the texture is released.
                releaseGpuSurface();
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(android.graphics.SurfaceTexture st) {}
        });
        gpuTexture = t;
        addView(t, 0);
    }

    /** libnsh stops presenting into {@link #gpuSurface}, which is released. */
    private void releaseGpuSurface() {
        if (gpuSurface == null) return;
        long handle = mounter.handle();
        if (handle != 0) Native.gpuWindow(handle, id, null, 0, 0);
        gpuSurface.release();
        gpuSurface = null;
    }

    /** Its node is deleted, or the app stopped: its texture goes. */
    void dropGpuView() {
        setGpuView(false);
    }

    /** A fill shader's and a GPU view's textures clip to the box's shape, as a read-back frame does. */
    @Override
    protected boolean drawChild(Canvas canvas, View child, long drawingTime) {
        if (piece >= 0 && child != shaderTexture && child != gpuTexture) {
            float[] r = pieces[piece];
            if (!childDrawsIn(this, child, r[0], r[1], r[2], r[3])) {
                Object tag = child.getTag(R_SKIPPED);
                child.setTag(R_SKIPPED, (tag == null ? 0 : (Integer) tag) | 1 << piece);
                skippedAny = true;
                return false;
            }
        }
        if (child != shaderTexture && child != gpuTexture && child != content) {
            Box owner = scaling();
            if (owner == null) {
                if (BACKDROPS && Backdrop.recording && Backdrop.drawKept(canvas, this, child)) return false;
                return super.drawChild(canvas, child, drawingTime);
            }
            // A shared element's move scales the children it laid out at their size to its current one,
            // inside the clip, computed per frame as the frame moves.
            float k = owner.getWidth() / owner.followWidth;
            canvas.save();
            canvas.translate(0, (owner.getHeight() - owner.followHeight * k) / 2);
            canvas.scale(k, k);
            boolean more = super.drawChild(canvas, child, drawingTime);
            canvas.restore();
            return more;
        }
        if (child == content) return super.drawChild(canvas, child, drawingTime);
        Rect bounds = shaderBounds();
        bounds.set(0, 0, getWidth(), getHeight());
        canvas.save();
        if (decor.rounded()) canvas.clipPath(decor.shape(bounds, 0, shaderPath()));
        else canvas.clipRect(bounds);
        boolean more = super.drawChild(canvas, child, drawingTime);
        canvas.restore();
        return more;
    }

    /** {@code child} drawn as it is, for the picture {@link Backdrop#drawKept} keeps of it. */
    void drawChildAnew(Canvas canvas, View child) {
        super.drawChild(canvas, child, getDrawingTime());
    }

    /** Whether a child has a picture ({@link Backdrop#drawKept}), or one is being drawn. */
    boolean keepsPictures;

    /** The last recording of a backdrop that does not reach it ({@link Backdrop#drawKept}). */
    int outOfReach;

    /**
     * Whether its children draw only inside its bounds, and nothing but its {@link Decor} outside them; and it draws
     * the same until an invalidation in it, or of it, is reported.
     */
    boolean contained() {
        return getClass() == Box.class && getVisibility() == VISIBLE && !Effects.layered(this) && !hasShader() && !screen()
                && gpuTexture == null && getAnimation() == null && (clip && content == null || spilling == 0);
    }

    /** Its node is deleted: its shader goes, with its pictures and the surface it drew over. */
    void dropShader() {
        if (shader) setShader(false, FILL, 0, 0);
    }

    /** Whether a shader draws it, or a transition's picture stands in for its children. */
    boolean hasShader() {
        return shader || fromBitmap != null;
    }

    /** Whether it draws over the whole surface. */
    boolean screen() {
        return shaderRole == SCREEN || shaderRole == SCREEN_TRANSITION;
    }

    /**
     * Draws over the surface (a screen shader's frame, the surface as it is
     * until one comes), in place of another screen shader's frame.
     */
    private void takeScreen() {
        NshView host = mounter.host;
        if (host.screen == this) return;
        host.screen = this;
        // The surface changed unseen while another shader (or none) had it.
        stale = true;
        backdropChanged();
        host.invalidate();
    }

    /**
     * Stops drawing over the surface, which draws itself again: its display
     * list holds this shader's frame instead of the views. A screen shader
     * that replaced this one keeps it.
     */
    private void giveUpScreen() {
        NshView host = mounter.host;
        if (host.screen != this) return;
        host.screen = null;
        host.invalidate();
    }

    private boolean reads(int input) {
        return (shaderInputs & 1 << input) != 0;
    }

    /** The view its frame shows in. */
    View shown() {
        return screen() ? mounter.host : this;
    }

    /** Tells libnsh the size its frames are rendered at (the surface's for a screen shader). */
    void shaderSize() {
        long handle = mounter.handle();
        View v = shown();
        int w = v.getWidth(), h = v.getHeight();
        if (w <= 0 || h <= 0) {
            boolean hadShown = shaderBitmap != null || fromBitmap != null || replaced || transitionEnd != 0;
            shaderBitmap = null;
            fromBitmap = null;
            replaced = false;
            transitionEnd = 0;
            if (handle != 0) Native.shaderSize(handle, id, w, h);
            watch();
            if (hadShown) shown().invalidate();
            return;
        }
        if (handle != 0 && Native.shaderSize(handle, id, w, h)) mounter.host.requestFrames();
        watch();
    }

    /** What its pictures show changed (`SHADER_INPUT`). */
    void picturesChanged() {
        stale = true;
        backdropChanged();
        if (watching) shown().invalidate();
    }

    /**
     * A screen shader's surface: a view in it draws anew, which brings the
     * window frame its picture is taken before.
     */
    void surfaceChanged() {
        stale = true;
    }

    // --- Children clipped to their bounds ------------------------------------------------
    //
    // Boxes draw their children unclipped (`setClipChildren(false)`), as CSS's `overflow: visible` does, and HWUI
    // then counts any change of a child as damage without bounds (`RenderNode::damageSelf`: a node that does not
    // clip to its bounds dirties everything up to the nearest one that does), so one small animation (a progress
    // bar, a spinner) redraws the whole scroll view or window on every frame. A box whose children all draw only
    // inside their bounds, which lie inside the box, clips them: that clips nothing, and their damage stays theirs.
    // `ViewGroup.setClipChildren` sets every child's `clipToBounds`, so it is all children or none.
    //
    // A box with children stays inside when they all do, or when it clips them (`overflow: hidden`). A change deep
    // down does not always reach the boxes above: `View.invalidate` reports nothing from a view that is not
    // attached, or that is empty (a 0 × 0 box holding cells placed outside it, as a DataTable's are), and a box
    // clipping such a child would hide them all. So a box tells its parent itself whenever it comes to draw past
    // its bounds or stops ({@link #reportInside}), and counts its children again whenever it records (which a
    // layout, a new child or a style change brings); between recordings it counts from what they report: their
    // moves, transforms and styles ({@link #onDescendantInvalidated}).

    /** Tag of a child of a box whose drawing may reach past its bounds or the box's ({@link #spilling}). */
    private static final int R_SPILLS = 0x7f0e7f03;
    /** How many children may draw past their bounds or this box's ({@link #inside}): it clips them when none does. */
    private int spilling;
    private static final android.graphics.RectF BOUNDS = new android.graphics.RectF();

    @Override
    public void onViewAdded(View child) {
        super.onViewAdded(child);
        recheck(child);
    }

    @Override
    public void onViewRemoved(View child) {
        super.onViewRemoved(child);
        if (keepsPictures) Backdrop.forget(child);
        if (child.getTag(R_SPILLS) != null) {
            child.setTag(R_SPILLS, null);
            spilling--;
        }
        clipChildren();
    }

    /**
     * {@code v} moved, or a view in it was hidden or shown: an empty view (a 0 × 0 box of views placed outside it)
     * invalidates nothing itself, so the pictures kept of the boxes around it ({@link Backdrop#drawKept}) are told
     * here. A view added to it or taken out of it reports itself.
     */
    static void changedEmpty(View v) {
        if (v.getWidth() > 0 && v.getHeight() > 0 || !(v.getParent() instanceof Box)) return;
        if (BACKDROPS && Backdrop.keepsAny()) ((Box) v.getParent()).onDescendantInvalidated(v, v);
    }

    /** Lays {@code v} out, telling the boxes around it when it is empty and moved. */
    private static void layOut(View v, Frame f) {
        boolean moved = v.getLeft() != f.left || v.getTop() != f.top;
        v.layout(f.left, f.top, f.right, f.bottom);
        if (moved) changedEmpty(v);
    }

    /** Counts every child again ({@link #recheck}): what they report can miss changes made out of a window. */
    private void recheckAll() {
        for (int i = 0; i < getChildCount(); i++) {
            View child = getChildAt(i);
            boolean spills = !inside(child);
            if (spills == (child.getTag(R_SPILLS) != null)) continue;
            child.setTag(R_SPILLS, spills ? Boolean.TRUE : null);
            spilling += spills ? 1 : -1;
        }
        clipChildren();
    }

    /**
     * Counts {@code child} in {@link #spilling} as it is now. Its moves, transforms, styles and its own clipping
     * all invalidate it or report a property change, which reaches here first ({@link #onDescendantInvalidated}).
     */
    void recheck(View child) {
        boolean spills = !inside(child);
        if (spills == (child.getTag(R_SPILLS) != null)) {
            clipChildren();
            return;
        }
        child.setTag(R_SPILLS, spills ? Boolean.TRUE : null);
        spilling += spills ? 1 : -1;
        clipChildren();
    }

    private void clipChildren() {
        setClipChildren(spilling == 0);
        reportInside();
    }

    /** Whether this box counted as drawing inside its bounds ({@link #drawsInside}) when its parent last heard. */
    private boolean reportedInside;

    /**
     * Tells the parent when this box comes to draw past its bounds or stops: directly, since an invalidation of an
     * empty box, or one out of a window, reaches no parent (a DataTable's 0 × 0 box of cells placed outside it).
     */
    private void reportInside() {
        boolean inside = drawsInside(this);
        if (inside == reportedInside) return;
        reportedInside = inside;
        if (getParent() instanceof Box) ((Box) getParent()).recheck(this);
    }

    /**
     * Whether {@code child} draws only inside its bounds, and they (transformed) lie inside this box, or this box
     * clips its children to its shape (`overflow: hidden`, which keeps what shows, and what
     * {@code getChildVisibleRect} reports, inside its bounds either way: a bar sliding through its track).
     */
    private boolean inside(View child) {
        if (child.getVisibility() != VISIBLE) return true;
        if (!drawsInside(child)) return false;
        if (clip && content == null) return true;
        float w = getWidth(), h = getHeight();
        android.graphics.Matrix m = Skew.matrix(child);
        if (m.isIdentity()) {
            return child.getLeft() >= 0 && child.getTop() >= 0 && child.getRight() <= w && child.getBottom() <= h;
        }
        android.graphics.RectF r = BOUNDS;
        r.set(0, 0, child.getWidth(), child.getHeight());
        m.mapRect(r);
        r.offset(child.getLeft(), child.getTop());
        // Transforms land on fractions of a pixel.
        final float e = 0.01f;
        return r.left >= -e && r.top >= -e && r.right <= w + e && r.bottom <= h + e;
    }

    /**
     * Whether {@code v} draws only inside its bounds: a box (its children clipped or all inside it), a canvas, an
     * image or a text whose glyphs were measured inside it ({@link TextBox#drawsInside}: glyphs may reach past their
     * line boxes, as in CSS), without an outer shadow or outline, a filter or layer of its own, a shader (which may
     * reach past the box) or Material elevation. Views NSH does not draw itself (components, widgets, web views) are
     * not known to.
     */
    static boolean drawsInside(View v) {
        if (Effects.layered(v) || v.getElevation() != 0) return false;
        if (v instanceof ImageBox) return ((ImageBox) v).decor.drawsInside();
        if (v instanceof TextBox) return ((TextBox) v).drawsInside();
        if (!(v instanceof Box) || v instanceof ComponentBox || v instanceof WidgetBox) return false;
        Box b = (Box) v;
        if (!b.decor.drawsInside() || b.hasShader() || b.screen()) return false;
        // Its children clipped to its shape, or all of them inside it ({@link #spilling}, which it reports).
        return b.getChildCount() == 0 || b.clip && b.content == null || b.spilling == 0;
    }

    @Override
    public void onDescendantInvalidated(View child, View target) {
        super.onDescendantInvalidated(child, target);
        if (keepsPictures) Backdrop.forget(child);
        // A child's own change (a move, a transform, a style, its children's clipping), not a deeper one's.
        if (child == target && child.getParent() == this) recheck(child);
        if (skippedAny && child.getParent() == this) recheckPieces(child, target);
        stale = true;
        // The children it draws stay inside its shape, which clips them: once one may draw in a corner it left
        // unclipped, it records anew (only then: recording it on every change would damage all of it, and up to
        // the nearest box clipping its children, on every frame of an animation inside).
        if (culledCorners && child.getParent() == this && drawsInCulledCorner(child, target)) invalidateInside();
        // Each invalidation reaches the outermost box once: the backdrops it may show in record anew.
        if (BACKDROPS && !(getParent() instanceof Box)) Backdrop.changed(this, target);
    }

    /** Whether boxes can blur their backdrop ({@link Backdrop}, API 31). */
    private static final boolean BACKDROPS = android.os.Build.VERSION.SDK_INT >= 31;

    /**
     * Invalidates this box for a change of what it draws itself, which stays
     * inside its bounds (a canvas's drawing, children clipped to its shape):
     * only backdrops over its bounds record anew ({@link Backdrop#changed}).
     */
    void invalidateInside() {
        if (!BACKDROPS) {
            invalidate();
            return;
        }
        // A box clipping its children invalidates inside while a child's report is on its way.
        View reporting = Backdrop.inside;
        Backdrop.inside = this;
        try {
            invalidate();
        } finally {
            Backdrop.inside = reporting;
        }
        insideOnly = true;
    }

    /**
     * Whether its invalidation since it last drew was reported as inside its
     * bounds ({@link #invalidateInside}). Android reports a view's first
     * invalidation before it draws and drops the next ones, so one of
     * another kind is reported here.
     */
    private boolean insideOnly;

    @Override
    public void invalidate() {
        if (insideOnly && Backdrop.inside != this) changedAnywhere();
        super.invalidate();
        // A new style (a shadow, an outline, `overflow`) comes with an invalidation.
        reportInside();
    }

    @Override
    public void invalidateDrawable(android.graphics.drawable.Drawable drawable) {
        if (insideOnly) changedAnywhere();
        super.invalidateDrawable(drawable);
    }

    @Override
    protected boolean verifyDrawable(android.graphics.drawable.Drawable who) {
        return who == decor || super.verifyDrawable(who);
    }

    private void changedAnywhere() {
        insideOnly = false;
        View outer = this;
        while (outer.getParent() instanceof Box) outer = (View) outer.getParent();
        Backdrop.changed(outer, this);
        BackdropWatch.changed(outer, this, false);
    }

    /** Whether a transition started here still runs. */
    private boolean transitioning() {
        return replaced || android.os.SystemClock.uptimeMillis() < transitionEnd;
    }

    /** Whether pictures are taken before every window frame. */
    private boolean needsPictures() {
        if (!shader || !Pictures.supported()) return false;
        View v = shown();
        if (v.getWidth() <= 0 || v.getHeight() <= 0) return false;
        boolean effect = shaderRole == EFFECT || shaderRole == SCREEN;
        boolean transition = shaderRole == TRANSITION || shaderRole == SCREEN_TRANSITION;
        return effect && reads(CONTENT) || transition && reads(TO) && transitioning() || reads(BACKDROP);
    }

    /** Starts or stops taking pictures before window frames, as needed. */
    private void watch() {
        boolean want = needsPictures() && isAttachedToWindow();
        watchBackdrop(want && reads(BACKDROP));
        if (want == watching) return;
        watching = want;
        if (want) getViewTreeObserver().addOnPreDrawListener(picturing);
        else getViewTreeObserver().removeOnPreDrawListener(picturing);
    }

    /** Starts or stops following changes behind it ({@link BackdropWatch}). */
    private void watchBackdrop(boolean on) {
        if (on && backdropWatch == null) {
            backdropWatch = new BackdropWatch(this);
            backdropWatch.start();
        } else if (!on && backdropWatch != null) {
            backdropWatch.stop();
            backdropWatch = null;
        }
    }

    /** Its backdrop is pictured again before the next frame, whatever changed behind it. */
    private void backdropChanged() {
        if (backdropWatch != null) backdropWatch.invalidate();
    }

    @Override
    protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        if (shader && screen() && mounter.host.screen == null) takeScreen();
        watch();
    }

    @Override
    public void onVisibilityAggregated(boolean isVisible) {
        super.onVisibilityAggregated(isVisible);
        mounter.keyframeVisibility(id, isVisible);
    }

    @Override
    protected void onDetachedFromWindow() {
        cancelCustomComposition();
        // Its subtree left the window, maybe before its node is deleted:
        // the surface shows as it is (moved, it takes it back when attached).
        giveUpScreen();
        if (watching) {
            getViewTreeObserver().removeOnPreDrawListener(picturing);
            watching = false;
        }
        watchBackdrop(false);
        // Each holds a HardwareRenderer and an ImageReader: they go now and
        // are made again for the first picture once it is back, which is
        // due then (what it shows may have changed out of the window).
        if (pictures != null) pictures.release();
        if (backdropPictures != null) backdropPictures.release();
        pictures = backdropPictures = null;
        stale = true;
        super.onDetachedFromWindow();
        // Out of a window, nothing reports what changes under it.
        if (keepsPictures) {
            for (int i = 0; i < getChildCount(); i++) Backdrop.forget(getChildAt(i));
            keepsPictures = false;
        }
    }

    /**
     * Before a window frame: the pictures that changed go to libnsh. The
     * children (a screen shader's surface: `NshView.onDescendantInvalidated`)
     * are pictured only after they drew anew; the backdrop only after
     * something that may show in it changed ({@link BackdropWatch}), libnsh
     * dropping one equal to the last.
     */
    private void takePictures() {
        long handle = mounter.handle();
        if (handle == 0 || !needsPictures()) {
            watch();
            return;
        }
        boolean[] wants = new boolean[1];
        if (stale) {
            int input = shaderRole == EFFECT || shaderRole == SCREEN ? CONTENT : TO;
            if (reads(input)) picture(input, false, wants);
            stale = false;
        }
        if (reads(BACKDROP)) {
            View v = shown();
            int m = screen() ? 0 : shaderOverflow;
            int w = v.getWidth() + 2 * m, h = v.getHeight() + 2 * m;
            if (backdropWatch == null) {
                picture(BACKDROP, false, wants);
            } else if (backdropWatch.due(w, h, m)) {
                // Marked taken first: a change reported while it is drawn makes the next one due.
                backdropWatch.taken(w, h, m);
                if (!picture(BACKDROP, false, wants)) backdropWatch.invalidate();
            }
        }
        if (wants[0]) mounter.host.requestFrames();
    }

    /**
     * Takes picture `input` (the backdrop, or what the children draw: `now`,
     * what shows on screen, the frame where it replaces them), covering the
     * box and its overflow; returns whether a picture was taken, and sets
     * `wants[0]` when non-null if libnsh wants a frame.
     */
    private boolean picture(int input, boolean now, boolean[] wants) {
        View v = shown();
        int m = screen() ? 0 : shaderOverflow;
        int w = v.getWidth() + 2 * m, h = v.getHeight() + 2 * m;
        boolean backdrop = input == BACKDROP;
        if (backdrop && backdropPictures == null) backdropPictures = new Pictures();
        if (!backdrop && pictures == null) pictures = new Pictures();
        long handle = mounter.handle();
        return (backdrop ? backdropPictures : pictures).take(w, h, canvas -> {
            canvas.translate(m, m);
            if (backdrop) Pictures.drawBehind(canvas, v);
            else if (now && (replaced || fromBitmap != null)) drawFrame(canvas);
            else if (screen()) mounter.host.drawSurface(canvas);
            else drawChildren(canvas);
        }, (pixels, pw, ph, stride) -> {
            if (input == FROM) keepFrom(pixels, pw, ph, stride);
            boolean wantsFrame = Native.shaderInput(handle, id, input, pixels, pw, ph, stride);
            if (wants != null) wants[0] |= wantsFrame;
        });
    }

    /** Copies the `from` rows (`stride` bytes apart) into {@link #fromBitmap}. */
    private void keepFrom(java.nio.ByteBuffer pixels, int width, int height, int stride) {
        if (fromBitmap == null || fromBitmap.getWidth() != width || fromBitmap.getHeight() != height) {
            fromBitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
        }
        if (stride == width * 4) {
            fromBitmap.copyPixelsFromBuffer(pixels);
            return;
        }
        java.nio.ByteBuffer tight = java.nio.ByteBuffer.allocateDirect(width * height * 4);
        for (int y = 0; y < height; y++) {
            pixels.limit(y * stride + width * 4).position(y * stride);
            tight.put(pixels);
        }
        tight.rewind();
        fromBitmap.copyPixelsFromBuffer(tight);
    }

    /**
     * A transition starts (`SHADER_TRANSITION`), before the rest of its batch:
     * what shows now becomes its `from`, and its progress runs over `ms`.
     * `reverse`: the value went back to the one the running transition
     * left, which turns around from where it is (its `from` kept).
     */
    void startTransition(float ms, boolean reverse) {
        long handle = mounter.handle();
        boolean transition = shaderRole == TRANSITION || shaderRole == SCREEN_TRANSITION;
        if (!shader || !transition || handle == 0 || !Pictures.supported()) return;
        if (shown().getWidth() <= 0 || shown().getHeight() <= 0) return;
        if (reverse && transitioning() && Native.shaderTransition(handle, id, ms, true)) {
            stale = true;
            shown().invalidate();
            mounter.host.requestFrames();
            watch();
            return;
        }
        if (!picture(FROM, true, null) || !Native.shaderTransition(handle, id, ms, false)) {
            // No run (no GPU): the children show as they are, not the
            // picture of what showed.
            if (!transitioning()) fromBitmap = null;
            return;
        }
        transitionEnd = android.os.SystemClock.uptimeMillis() + Math.round(ms);
        stale = true;
        shown().invalidate();
        mounter.host.requestFrames();
        watch();
    }

    /**
     * A new frame: premultiplied RGBA rows, copied before returning (the
     * buffer is libnsh's); whether it `replaces` the children, how far it
     * reaches beyond the box (`overflow`, points).
     */
    @Override
    public void shaderFrame(java.nio.ByteBuffer pixels, int width, int height, boolean replaces, float overflow) {
        if (!shader) return;
        if (pixels == null || width <= 0 || height <= 0) {
            shaderBitmap = null;
        } else {
            if (shaderBitmap == null || shaderBitmap.getWidth() != width || shaderBitmap.getHeight() != height) {
                shaderBitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
            }
            shaderBitmap.copyPixelsFromBuffer(pixels);
        }
        shaderOverflow = Math.round(Math.max(0, overflow) * mounter.density);
        replaced = replaces && shaderBitmap != null;
        if (replaced || !transitioning()) fromBitmap = null;
        shown().invalidate();
        watch();
    }

    /** The shader's frame, stretched over the box inside its rounded corners, under the children. */
    @Override
    protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        if (shaderRole != FILL || shaderBitmap == null || getWidth() <= 0 || getHeight() <= 0) return;
        Rect bounds = shaderBounds();
        bounds.set(0, 0, getWidth(), getHeight());
        canvas.save();
        if (decor.rounded()) canvas.clipPath(decor.shape(bounds, 0, shaderPath()));
        else canvas.clipRect(bounds);
        bounds.inset(-shaderOverflow, -shaderOverflow);
        canvas.drawBitmap(shaderBitmap, null, bounds, shaderPaint());
        canvas.restore();
    }

    /**
     * Draws the frame where it replaces the children (or the surface), from
     * the box's top-left, or what showed when a transition started until its
     * first frame comes; false where they show as they are.
     */
    private boolean drawFrame(Canvas canvas) {
        Bitmap bitmap = replaced ? shaderBitmap : transitioning() ? fromBitmap : null;
        if (bitmap == null) return false;
        int m = screen() ? 0 : shaderOverflow;
        View v = shown();
        Rect bounds = shaderBounds();
        bounds.set(-m, -m, v.getWidth() + m, v.getHeight() + m);
        canvas.drawBitmap(bitmap, null, bounds, shaderPaint());
        return true;
    }

    /** Draws the surface's frame for a screen shader; false where the surface shows as it is. */
    boolean drawScreen(Canvas canvas) {
        return drawFrame(canvas);
    }

    /** Its style clips its children ({@code overflow: hidden}) or not. */
    void setStyleClip(boolean clips) {
        styleClip = clips;
        clip = clips || followMove != null;
        updateClip();
    }

    /**
     * Its children follow its frame's move {@code move} (`MountItem::FrameContent`): clipped to its
     * bounds whatever its {@code overflow}, and with {@code scale} drawn scaled from {@code width} by
     * {@code height} (px) to its current size, filling its width, centered. Null: they go back to
     * its own {@code overflow} and size.
     */
    void follow(android.animation.Animator move, boolean scale, float width, float height) {
        if (move == null && followMove == null) return;
        followMove = move;
        followScale = move != null && scale && width > 0;
        followWidth = width;
        followHeight = height;
        clip = styleClip || move != null;
        updateClip();
        if (content != null) content.invalidate();
    }

    /** The move {@code move} ended: unless a later one took over, its children stop following it. */
    void followEnded(android.animation.Animator move) {
        if (followMove == move) follow(null, false, 0, 0);
    }

    /** The box whose children a shared element's move scales ({@link #follow}): the one it wraps for a wrapper. */
    private Box scaling() {
        Box owner = contentWrapper && getParent() instanceof Box ? (Box) getParent() : this;
        return owner.followScale ? owner : null;
    }

    /** Whether a shared element's move scales its children. */
    boolean scalesChildren() {
        return followScale;
    }

    /** Applies clipping after a style change. */
    void updateClip() {
        boolean split = clip && decor.hasOuterShadows();
        if (split && content == null) {
            // Clipping this view would clip its shadow: children move into a
            // content box that clips instead.
            content = new Box(getContext(), mounter, id);
            content.setClickable(false);
            content.contentWrapper = true;
            if (shaderTexture != null) removeView(shaderTexture);
            if (gpuTexture != null) removeView(gpuTexture);
            while (getChildCount() > 0) {
                View child = getChildAt(0);
                removeViewAt(0);
                content.addView(child);
            }
            addView(content);
            if (gpuTexture != null) addView(gpuTexture, 0);
            if (shaderTexture != null) addView(shaderTexture, 0);
            content.layout(0, 0, getWidth(), getHeight());
        } else if (!split && content != null) {
            Box old = content;
            content = null;
            removeView(old);
            while (old.getChildCount() > 0) {
                View child = old.getChildAt(0);
                old.removeViewAt(0);
                addView(child);
            }
        }
        if (content != null) {
            System.arraycopy(decor.radii, 0, content.decor.radii, 0, 4);
            content.decor.continuous = decor.continuous;
            content.clip = true;
            content.decor.clip(content, true);
            decor.clip(this, false);
        } else {
            decor.clip(this, clip && !outlinePathClip());
        }
        invalidate();
    }

    /** A transition moved the corners of its decoration, or ({@code moving} false) is done: what clips its children follows. */
    void cornersChanged(boolean moving) {
        decor.cornersChanged(this, moving);
        if (content == null) return;
        // Where it clips by path, that is in what it recorded.
        boolean recorded = content.decor.needsPathClip(true);
        System.arraycopy(decor.radii, 0, content.decor.radii, 0, 4);
        content.decor.cornersChanged(content, moving);
        if (recorded || content.decor.needsPathClip(true)) content.invalidate();
    }

    /**
     * Whether an `overflow: hidden` (or move-clipped) box that draws a visible outline and no
     * outer shadow clips its children and self-drawn content by path while its render node stays
     * unclipped. Unlike the shadow's content wrapper this never moves children, so a focus/active
     * outline toggle cannot drop an input's focus, close the keyboard or cancel a touch.
     */
    boolean outlinePathClip() {
        return clip && content == null && !decor.hasOuterShadows() && decor.hasVisibleOutline();
    }

    @Override
    public void draw(Canvas canvas) {
        insideOnly = false;
        decor.drawClipped(canvas, this, () -> {
            decor.drawUnder(canvas, this);
            super.draw(canvas);
        });
    }

    @Override
    protected void dispatchDraw(Canvas canvas) {
        // An effect, or a running transition, shows its frame instead (the
        // children still take touches and stay accessible).
        if (!screen() && outlinePathClip()) {
            // clipToOutline is off while the outline shows, and drawFrame reaches
            // into shaderOverflow with no clip of its own: clip it to the shape.
            int save = canvas.save();
            canvas.clipPath(decor.shape(new Rect(0, 0, getWidth(), getHeight()), 0, clipPath()));
            boolean drawn = drawFrame(canvas);
            canvas.restoreToCount(save);
            if (drawn) return;
            drawChildren(canvas);
            return;
        }
        if (!screen() && drawFrame(canvas)) return;
        drawChildren(canvas);
    }

    /** Draws the children as they are. */
    private void drawChildren(Canvas canvas) {
        clearSkipped();
        recheckAll();
        // The outline clips at the border's outer edge, so children would cover
        // the border at the corners: like CSS, a uniform border clips inside it.
        float inset = clip && decor.rounded() && decor.hasBorder() && decor.uniformBorder() ? decor.borderWidths[0] : 0;
        if ((decor.needsPathClip(clip) || outlinePathClip() || inset > 0) && content == null) {
            Path shape = decor.contentShape(new Rect(0, 0, getWidth(), getHeight()), inset, clipPath());
            // Not over a web view: {@link #drawInCorners} draws the children once per piece, a
            // corner's through a layer, and the WebView's Vulkan functor aborts when a frame
            // draws it that way (SIGTRAP in `WebViewFunctor::drawVk`, WebView 157 on Android
            // 17). A box holding one clips to the path instead, which draws its children once.
            // Nor while a shared element's move scales the children: the pieces take their unscaled bounds.
            if (decor.clipsContinuous() && canvas.isHardwareAccelerated() && !StackBox.showsWebView(this) && scaling() == null
                    && outside(shape, inset)) {
                drawInCorners(canvas);
                return;
            }
            culledCorners = false;
            canvas.save();
            canvas.clipPath(shape);
            super.dispatchDraw(canvas);
            canvas.restore();
        } else {
            culledCorners = false;
            super.dispatchDraw(canvas);
        }
    }

    /**
     * Whether the last {@link #drawInCorners} display list skipped any corner
     * layer or dispatch. While true, {@link #onDescendantInvalidated}
     * invalidates this box so its display list re-records (running up to four
     * {@link #hasDrawingInRect} walks) on any descendant change, including
     * property-only animations such as transforms or alpha. Keep
     * {@link #hasDrawingInRect} lightweight and allocation-free.
     */
    private boolean culledCorners;

    /**
     * Draws the children clipped to continuous corners without clipping to
     * their path. The GPU clips to a path of cubics through a coverage mask
     * made for each draw inside it, every frame: the gallery's index, a
     * banner of 330 dots and cards, uploaded 440 textures a frame. Here the
     * children are drawn clipped to rectangles (the shape's box but its
     * corners' squares), which the GPU clips exactly, and into a small layer
     * per corner's square, where what lies outside the corner
     * ({@link #outside}) is erased: those paths stay while the box does, so
     * their coverage is made once. A box too small for its corners' squares
     * to leave a middle is drawn into one layer, and so is one with a child
     * drawn through a layer of its own ({@link Effects#layered}): drawn in
     * seven pieces, each under another clip, hwui would filter the child's
     * layer again for each (a blurred child: seven blurs a frame, the
     * gallery's Aurora card at 75–85 % janky frames on a Pixel 10 Pro).
     */
    private void drawInCorners(Canvas canvas) {
        float left = edges[0], top = edges[1], right = edges[2], bottom = edges[3];
        float l = edges[4], t = edges[5], r = edges[6], b = edges[7];
        if (l >= r || t >= b) {
            if (!hasDrawingInRect(this, left, top, right, bottom)) {
                culledCorners = true;
                return;
            }
            culledCorners = false;
            drawFullCornerLayer(canvas, left, top, right, bottom);
            return;
        }
        int corners = 0;
        if (l > left && t > top && hasDrawingInRect(this, left, top, l, t)) corners |= 1;
        if (right > r && t > top && hasDrawingInRect(this, r, top, right, t)) corners |= 2;
        if (right > r && bottom > b && hasDrawingInRect(this, r, b, right, bottom)) corners |= 4;
        if (l > left && bottom > b && hasDrawingInRect(this, left, b, l, bottom)) corners |= 8;
        cornersDrawn = corners;
        if (corners == 0) {
            culledCorners = true;
            canvas.save();
            canvas.clipRect(left, top, right, bottom);
            super.dispatchDraw(canvas);
            canvas.restore();
            return;
        }
        if (layeredChild()) {
            culledCorners = false;
            drawFullCornerLayer(canvas, left, top, right, bottom);
            return;
        }
        culledCorners = corners != 0x0f;
        drawCornerBand(canvas, 0, left, t, right, b);
        drawCornerBand(canvas, 1, l, top, r, t);
        drawCornerBand(canvas, 2, l, b, r, bottom);
        if ((corners & 1) != 0) drawCornerSquare(canvas, 0, left, top, l, t);
        if ((corners & 2) != 0) drawCornerSquare(canvas, 1, r, top, right, t);
        if ((corners & 4) != 0) drawCornerSquare(canvas, 2, r, b, right, bottom);
        if ((corners & 8) != 0) drawCornerSquare(canvas, 3, left, b, l, bottom);
    }

    private void drawFullCornerLayer(Canvas canvas, float left, float top, float right, float bottom) {
        int layer = canvas.saveLayer(left, top, right, bottom, null);
        canvas.clipRect(left, top, right, bottom);
        super.dispatchDraw(canvas);
        for (Path p : outside) canvas.drawPath(p, eraser);
        canvas.restoreToCount(layer);
    }

    private void drawCornerBand(Canvas canvas, int band, float x0, float y0, float x1, float y1) {
        if (x1 <= x0 || y1 <= y0) return;
        canvas.save();
        canvas.clipRect(x0, y0, x1, y1);
        dispatchPiece(canvas, band, x0, y0, x1, y1);
        canvas.restore();
    }

    private void drawCornerSquare(Canvas canvas, int q, float x0, float y0, float x1, float y1) {
        int layer = canvas.saveLayer(x0, y0, x1, y1, null);
        canvas.clipRect(x0, y0, x1, y1);
        dispatchPiece(canvas, 3 + q, x0, y0, x1, y1);
        canvas.drawPath(outside[q], eraser);
        canvas.restoreToCount(layer);
    }

    // --- Pieces drawing only their children --------------------------------------------
    //
    // `drawInCorners` draws the children once per piece. A render node a frame reaches more than once, once it
    // changed, damages everything up to the nearest node that clips to its bounds (`RenderNode::prepareTreeImpl`:
    // "We hit the same node a second time"): a progress bar sweeping in a card with continuous corners redrew the
    // whole scroll view on every frame. Each piece draws only the children that may draw in it
    // ({@link #childDrawsIn}), so a child in the middle band is reached once. A skipped child that comes to draw in
    // a piece (a move, a transform, new text) records this box again ({@link #recheckPieces}).

    /** Tag of a child: the pieces ({@link #pieces}) it was left out of, as bits. */
    private static final int R_SKIPPED = 0x7f0e7f04;
    /** The pieces as last recorded (local px): the three bands, then the four corner squares. */
    private final float[][] pieces = new float[7][4];
    /** The piece being recorded, or -1. */
    private int piece = -1;
    /** Whether a child was left out of a piece since the children were last recorded. */
    private boolean skippedAny;

    private void dispatchPiece(Canvas canvas, int index, float x0, float y0, float x1, float y1) {
        float[] r = pieces[index];
        r[0] = x0;
        r[1] = y0;
        r[2] = x1;
        r[3] = y1;
        piece = index;
        try {
            super.dispatchDraw(canvas);
        } finally {
            piece = -1;
        }
    }

    /** The corners {@link #drawInCorners} last drew as squares (bits 1, 2, 4, 8 from the top left, clockwise). */
    private int cornersDrawn;

    /**
     * Whether {@code child} may now draw in a corner {@link #drawInCorners} left unclipped ({@link #culledCorners}),
     * once {@code target} under it changed.
     */
    private boolean drawsInCulledCorner(View child, View target) {
        if (edges == null) return true;
        boolean leaf = leafBounds(child, target);
        float left = edges[0], top = edges[1], right = edges[2], bottom = edges[3];
        float l = edges[4], t = edges[5], r = edges[6], b = edges[7];
        if (l >= r || t >= b) return drawsIn(leaf, child, left, top, right, bottom);
        return (cornersDrawn & 1) == 0 && l > left && t > top && drawsIn(leaf, child, left, top, l, t)
                || (cornersDrawn & 2) == 0 && right > r && t > top && drawsIn(leaf, child, r, top, right, t)
                || (cornersDrawn & 4) == 0 && right > r && bottom > b && drawsIn(leaf, child, r, b, right, bottom)
                || (cornersDrawn & 8) == 0 && l > left && bottom > b && drawsIn(leaf, child, left, b, l, bottom);
    }

    /** Where a changed leaf draws ({@link #leafBounds}), in this box's coordinates. */
    private static final android.graphics.RectF LEAF = new android.graphics.RectF();

    /**
     * Whether only {@code target} changed under {@code child} and it is a leaf drawing inside its bounds
     * ({@link #drawsInside}): then its bounds, mapped into this box ({@link #LEAF}), are all that may draw anew, and
     * a test of them stands for a walk of the child's subtree on every frame of its animation.
     */
    private boolean leafBounds(View child, View target) {
        if (target == child || !drawsInside(target) || target.getVisibility() != VISIBLE) return false;
        android.graphics.RectF r = LEAF;
        r.set(0, 0, target.getWidth(), target.getHeight());
        for (View v = target; v != this; ) {
            android.graphics.Matrix m = Skew.matrix(v);
            if (!m.isIdentity()) m.mapRect(r);
            if (!(v.getParent() instanceof View)) return false;
            View parent = (View) v.getParent();
            r.offset(v.getLeft() - parent.getScrollX(), v.getTop() - parent.getScrollY());
            v = parent;
        }
        return true;
    }

    /** {@link #childDrawsIn} for {@code child}, or the changed leaf's bounds ({@link #leafBounds}) when known. */
    private boolean drawsIn(boolean leaf, View child, float x0, float y0, float x1, float y1) {
        if (!leaf) return childDrawsIn(this, child, x0, y0, x1, y1);
        android.graphics.RectF r = LEAF;
        return r.right > x0 && r.left < x1 && r.bottom > y0 && r.top < y1;
    }

    /** Forgets which pieces children were left out of: the children are recorded anew. */
    private void clearSkipped() {
        if (!skippedAny) return;
        skippedAny = false;
        for (int i = 0; i < getChildCount(); i++) getChildAt(i).setTag(R_SKIPPED, null);
    }

    /**
     * Whether {@code child}, left out of some pieces, may now draw in one of them once {@code target} under it
     * changed: the box records anew.
     */
    private void recheckPieces(View child, View target) {
        Object tag = child.getTag(R_SKIPPED);
        if (tag == null) return;
        int skipped = (Integer) tag;
        boolean leaf = leafBounds(child, target);
        for (int i = 0; i < pieces.length; i++) {
            if ((skipped & (1 << i)) == 0) continue;
            float[] r = pieces[i];
            if (drawsIn(leaf, child, r[0], r[1], r[2], r[3])) {
                invalidate();
                return;
            }
        }
    }

    private static boolean hasUnboundedDrawable(android.graphics.drawable.Drawable d) {
        if (d instanceof android.graphics.drawable.RippleDrawable) {
            return ((android.graphics.drawable.RippleDrawable) d).getNumberOfLayers() == 0;
        }
        if (d instanceof android.graphics.drawable.LayerDrawable) {
            android.graphics.drawable.LayerDrawable layer = (android.graphics.drawable.LayerDrawable) d;
            for (int i = 0; i < layer.getNumberOfLayers(); i++) {
                if (hasUnboundedDrawable(layer.getDrawable(i))) return true;
            }
        }
        return false;
    }

    /**
     * Whether any visible drawing descendant of {@code group} may intersect
     * {@code [rx0, ry0, rx1, ry1]} in {@code group}'s local coordinates.
     * Transformed, filtered, shadowed, outlined, or unclipped descendants are
     * treated conservatively.
     */
    private static boolean hasDrawingInRect(ViewGroup group, float rx0, float ry0, float rx1, float ry1) {
        for (int i = 0; i < group.getChildCount(); i++) {
            if (childDrawsIn(group, group.getChildAt(i), rx0, ry0, rx1, ry1)) return true;
        }
        return false;
    }

    /**
     * Whether {@code child} of {@code group}, or a descendant, may draw in {@code [rx0, ry0, rx1, ry1]} in
     * {@code group}'s local coordinates ({@link #hasDrawingInRect}, one child).
     */
    private static boolean childDrawsIn(ViewGroup group, View child, float rx0, float ry0, float rx1, float ry1) {
        int sx = group.getScrollX(), sy = group.getScrollY();
        if (child.getVisibility() != View.VISIBLE || child.getAlpha() <= 0f) return false;
        if (!Skew.matrix(child).isIdentity()
                || Effects.layered(child)
                || child.getElevation() > 0f
                || child.getTranslationZ() > 0f
                || hasUnboundedDrawable(child.getForeground())
                || hasUnboundedDrawable(child.getBackground())) {
            return true;
        }
        Decor d = Decor.of(child);
        if (d != null && (d.hasOuterShadows() || d.outlineWidth > 0)) return true;
        float cl = child.getLeft() - sx, ct = child.getTop() - sy;
        float cr = child.getRight() - sx, cb = child.getBottom() - sy;
        boolean intersects = cr > rx0 && cl < rx1 && cb > ry0 && ct < ry1;
        if (child.getClass() == Box.class) {
            Box box = (Box) child;
            if (box.hasShader() && box.shaderOverflow > 0) return true;
            if (intersects) {
                if (box.hasShader()
                        || box.decor.hasAnyDecoration()
                        || box.getForeground() != null
                        || (box.getBackground() != null && box.getBackground() != box.decor)) {
                    return true;
                }
                if (hasDrawingInRect(box, rx0 - cl, ry0 - ct, rx1 - cl, ry1 - ct)) return true;
            } else if (!box.clip && hasDrawingInRect(box, rx0 - cl, ry0 - ct, rx1 - cl, ry1 - ct)) {
                return true;
            }
        } else if (child instanceof ViewGroup) {
            ViewGroup childGroup = (ViewGroup) child;
            if (intersects) {
                if (!child.willNotDraw() || (child instanceof Box)) return true;
                if (child.getForeground() != null) return true;
                if (d != null) {
                    if (d.hasAnyDecoration() || (child.getBackground() != null && child.getBackground() != d)) {
                        return true;
                    }
                } else if (child.getBackground() != null) {
                    return true;
                }
                if (hasDrawingInRect(childGroup, rx0 - cl, ry0 - ct, rx1 - cl, ry1 - ct)) return true;
            } else {
                if (child instanceof TextBox
                        && ((TextBox) child).textIntersects(rx0 - cl, ry0 - ct, rx1 - cl, ry1 - ct)) {
                    return true;
                }
                if (!childGroup.getClipChildren()
                        && hasDrawingInRect(childGroup, rx0 - cl, ry0 - ct, rx1 - cl, ry1 - ct)) {
                    return true;
                }
            }
        } else if (intersects) {
            return true;
        }
        return false;
    }

    /** Whether a child draws through a layer of its own. */
    private boolean layeredChild() {
        for (int i = 0; i < getChildCount(); i++) {
            if (Effects.layered(getChildAt(i))) return true;
        }
        return false;
    }

    /**
     * What lies outside continuous corners within the shape's box, one piece
     * per quarter of it (each only near its corner), for
     * {@link #drawInCorners}.
     */
    private Path[] outside;
    /**
     * For {@link #drawInCorners} (px): the shape's box (left, top, right,
     * bottom), then where its corners' squares end along each side (the
     * left ones' right edge, the top ones' bottom edge, the right ones' left
     * edge, the bottom ones' top edge), on whole pixels so the bands and the
     * squares meet on pixel edges (`clipRect` does not antialias).
     */
    private float[] edges;
    /** What {@link #outside} is for: width, height, inset and the four radii. */
    private float[] outsideFor;
    private android.graphics.Paint eraser;

    /** Updates {@link #outside} for `shape`; false where the paths could not be made. */
    private boolean outside(Path shape, float inset) {
        float w = getWidth(), h = getHeight();
        float[] key = {w, h, inset, decor.radii[0], decor.radii[1], decor.radii[2], decor.radii[3]};
        if (eraser != null && outside != null && java.util.Arrays.equals(key, outsideFor)) return true;
        if (outside == null) {
            outside = new Path[4];
            edges = new float[8];
            outsideFor = new float[7];
        }
        float left = inset, top = inset, right = w - inset, bottom = h - inset;
        float cx = (left + right) / 2, cy = (top + bottom) / 2;
        float[][] quarters = {{left, top, cx, cy}, {cx, top, right, cy}, {cx, cy, right, bottom}, {left, cy, cx, bottom}};
        android.graphics.RectF[] at = new android.graphics.RectF[4];
        for (int q = 0; q < 4; q++) {
            Path p = outside[q];
            if (p == null) outside[q] = p = new Path();
            else p.reset();
            p.addRect(quarters[q][0], quarters[q][1], quarters[q][2], quarters[q][3], Path.Direction.CW);
            if (!p.op(shape, Path.Op.DIFFERENCE)) {
                eraser = null;
                return false;
            }
            at[q] = new android.graphics.RectF();
            if (!p.isEmpty()) p.computeBounds(at[q], true);
        }
        edges[0] = left;
        edges[1] = top;
        edges[2] = right;
        edges[3] = bottom;
        edges[4] = (float) Math.ceil(Math.max(at[0].isEmpty() ? left : at[0].right, at[3].isEmpty() ? left : at[3].right));
        edges[5] = (float) Math.ceil(Math.max(at[0].isEmpty() ? top : at[0].bottom, at[1].isEmpty() ? top : at[1].bottom));
        edges[6] = (float) Math.floor(Math.min(at[1].isEmpty() ? right : at[1].left, at[2].isEmpty() ? right : at[2].left));
        edges[7] = (float) Math.floor(Math.min(at[2].isEmpty() ? bottom : at[2].top, at[3].isEmpty() ? bottom : at[3].top));
        if (eraser == null) {
            eraser = new android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG);
            eraser.setXfermode(new android.graphics.PorterDuffXfermode(android.graphics.PorterDuff.Mode.DST_OUT));
        }
        System.arraycopy(key, 0, outsideFor, 0, key.length);
        return true;
    }

    // --- Hover routing: pointerEvents -----------------------------------------

    /*
     * Hovers follow pointerEvents as touches do (below). Android gives a
     * hover to the topmost view under the pointer that handles it, and a
     * clickable view handles it whatever its pointerEvents. So an inert
     * overlay (pointerEvents none, a press-to-dismiss scrim kept mounted
     * while hidden) took the hovers of the views under it, and neither a
     * mouse nor a screen reader's touch exploration (TalkBack explores with
     * hover events) reached them.
     *
     * ViewGroup keeps its own hover state and sends no exit or enter when
     * only pointerEvents changes: a box that turns inert while hovered stays
     * its parent's hover target, with no exit until the pointer leaves its
     * area (a full-screen overlay's never), so it sends itself the exit.
     *
     * A table's rows are read where a finger explores them, though they
     * take no pointer: the scroll view over them lets that hover through
     * (ScrollBox.dispatchHoverEvent), and rowsLayer passes it to them.
     */

    /** The last hover this box passed on, to its children or itself, was not an exit. */
    private boolean hoverPassed;
    /** The last hover this box handled itself was not an exit. */
    private boolean hoverSelf;
    /** Whether the installed listener received an enter without its exit. */
    private boolean hoverListenerInside;
    /** The installed listener, as given (the view holds it wrapped). */
    private View.OnHoverListener hoverListener;
    /**
     * A move that would bring the pointer in, held until the dispatch it came in ends. ViewGroup counts itself
     * hovered whenever no child takes the hover, even while the box ignores it (box-none); when a child takes it
     * then, ViewGroup sends the box a last move and its exit, and that move is no arrival.
     */
    private MotionEvent hoverEnterHeld;

    @Override
    public void setOnHoverListener(View.OnHoverListener listener) {
        dropHeldHoverEnter();
        hoverListener = listener;
        if (listener == null) {
            // A listener installed later starts outside: its first move
            // brings the enter.
            hoverListenerInside = false;
            super.setOnHoverListener(null);
            return;
        }
        // A listener replacing another (the view's events or tracked states
        // changed under the pointer) reports for the same view, so it goes
        // on from where the last one was: no second enter while inside.
        // View invokes the listener before onHoverEvent, so that method's
        // pointerEvents guard cannot protect the engine's hover state.
        super.setOnHoverListener((view, event) -> {
            int action = event.getActionMasked();
            if (pointerEvents == 1 || pointerEvents == 2) {
                dropHeldHoverEnter();
                if (hoverListenerInside) {
                    hoverListenerInside = false;
                    listenerAs(listener, event, MotionEvent.ACTION_HOVER_EXIT);
                }
                return false;
            }
            if (!hoverListenerInside && action == MotionEvent.ACTION_HOVER_MOVE) {
                // Sent on with its enter once the dispatch ends without an exit (dispatchHoverEvent).
                dropHeldHoverEnter();
                hoverEnterHeld = MotionEvent.obtainNoHistory(event);
                return false;
            }
            if (action == MotionEvent.ACTION_HOVER_ENTER) {
                dropHeldHoverEnter();
                hoverListenerInside = true;
            }
            if (action == MotionEvent.ACTION_HOVER_EXIT) {
                if (hoverEnterHeld != null) {
                    // The held move was the last before this exit: the pointer never came in.
                    dropHeldHoverEnter();
                    return false;
                }
                if (!hoverListenerInside) return false;
                hoverListenerInside = false;
            }
            return listener.onHover(view, event);
        });
    }

    private boolean listenerAs(View.OnHoverListener listener, MotionEvent event, int action) {
        MotionEvent copy = MotionEvent.obtainNoHistory(event);
        copy.setAction(action);
        try {
            return listener.onHover(this, copy);
        } finally {
            copy.recycle();
        }
    }

    private void dropHeldHoverEnter() {
        if (hoverEnterHeld != null) {
            hoverEnterHeld.recycle();
            hoverEnterHeld = null;
        }
    }

    /** The dispatch ended with no exit after a held move: the pointer came in, so the listener gets the enter and the move. */
    private void sendHeldHoverEnter() {
        MotionEvent move = hoverEnterHeld;
        View.OnHoverListener listener = hoverListener;
        if (move == null) return;
        hoverEnterHeld = null;
        try {
            if (listener == null) return;
            hoverListenerInside = true;
            listenerAs(listener, move, MotionEvent.ACTION_HOVER_ENTER);
            listener.onHover(this, move);
        } finally {
            move.recycle();
        }
    }

    @Override
    protected boolean dispatchHoverEvent(MotionEvent e) {
        // The views' calls go to the engine in the desktops' order once the outermost box is done.
        mounter.hoverBegin();
        try {
            boolean handled = dispatchHoverRouted(e);
            sendHeldHoverEnter();
            return handled;
        } finally {
            mounter.hoverEnd();
        }
    }

    private boolean dispatchHoverRouted(MotionEvent e) {
        boolean exit = e.getActionMasked() == MotionEvent.ACTION_HOVER_EXIT;
        if (pointerEvents == 1 && !(rowsLayer && explores(e))) {
            if (!hoverPassed) return false;
            hoverPassed = false;
            if (exit) return super.dispatchHoverEvent(e);
            hoverAs(e, MotionEvent.ACTION_HOVER_EXIT, true);
            return false;
        }
        hoverPassed = !exit;
        return super.dispatchHoverEvent(e);
    }

    @Override
    public boolean onInterceptHoverEvent(MotionEvent e) {
        if (pointerEvents == 3) return true;
        return super.onInterceptHoverEvent(e);
    }

    @Override
    public boolean onHoverEvent(MotionEvent e) {
        int action = e.getActionMasked();
        boolean exit = action == MotionEvent.ACTION_HOVER_EXIT;
        if (pointerEvents == 2) {
            if (!hoverSelf) return false;
            hoverSelf = false;
            if (exit) return super.onHoverEvent(e);
            hoverAs(e, MotionEvent.ACTION_HOVER_EXIT, false);
            return false;
        }
        // Box-none no longer: the group, which counted this view hovered all
        // along, sends a move, not the enter that marks it hovered.
        if (!hoverSelf && action == MotionEvent.ACTION_HOVER_MOVE) hoverAs(e, MotionEvent.ACTION_HOVER_ENTER, false);
        hoverSelf = !exit;
        return super.onHoverEvent(e);
    }

    /** {@code e} as {@code action}, through the group (children and self) or to this view only. */
    private void hoverAs(MotionEvent e, int action, boolean group) {
        MotionEvent copy = MotionEvent.obtainNoHistory(e);
        copy.setAction(action);
        if (group) super.dispatchHoverEvent(copy);
        else super.onHoverEvent(copy);
        copy.recycle();
    }

    // --- Touch routing: pointerEvents and hitSlop -----------------------------

    // The down time of the touch whose DOWN this view, or a view inside it, took; -1 for none.
    private long tookDown = -1;

    @Override
    public boolean dispatchTouchEvent(MotionEvent e) {
        boolean handled = dispatchTouch(e);
        if (e.getActionMasked() == MotionEvent.ACTION_DOWN) {
            tookDown = handled ? e.getDownTime() : -1;
        }
        // Interactive glass follows the touches this view or a view inside it took.
        if (decor.glass != null) decor.glass.touch(e, handled);
        return handled;
    }

    /**
     * Whether this view, or a view inside it, took the DOWN of a touch: the views on the touch's path, which a
     * scroll view around asks about to find the pan the touch went to.
     *
     * @param downTime the down time of the touch
     * @return whether the touch's DOWN went to this view or into it
     */
    boolean took(long downTime) {
        return tookDown == downTime;
    }

    private boolean dispatchTouch(MotionEvent e) {
        if (pointerEvents == 1) return false;
        int action = e.getActionMasked();
        // Under a sibling box that takes touches where the finger lands: the
        // touch went to it (and, untaken, goes on to the parent), never on to
        // the views it covers, as UIKit's hit test gives it to the topmost view.
        if (action == MotionEvent.ACTION_DOWN && covered(this)) return false;
        // Outside its clip path, neither the box nor its children: the touch
        // goes on to what is under it.
        if (action == MotionEvent.ACTION_DOWN && decor.clipsOut(this, e.getX(), e.getY())) {
            overflowTarget = null;
            return false;
        }
        if (action == MotionEvent.ACTION_DOWN) {
            overflowTarget = null;
            // ViewGroup clears the request its children made not to
            // intercept at each DOWN. A touch this box hands a child itself
            // (below) skips that, so the last such gesture's request stays
            // set here, and the next request from a child stops at this box
            // (Android assumes its ancestors have it too), short of a scroll
            // view around it. A clipped box's content wrapper holds a
            // request of its own.
            requestDisallowInterceptTouchEvent(false);
            if (container() != this) container().requestDisallowInterceptTouchEvent(false);
            // ViewGroup only delivers a touch to a child that contains it: a
            // touch on a descendant placed outside its parent (a dropdown
            // under its field) goes to the child whose area holds it, and
            // a touch outside this box (delivered so by its parent) only
            // to its children, never to the box itself.
            float x = e.getX(), y = e.getY();
            boolean outside = x < 0 || y < 0 || x >= getWidth() || y >= getHeight();
            if (outside || hasOverflowingChild() || hasSkewedChild()) {
                View target = pointerEvents == 3 ? null : overflowChild(x, y, outside);
                if (target != null && dispatchTo(target, e)) {
                    overflowTarget = target;
                    return true;
                }
                // Outside this box but in a child's hit slop, which the
                // box's area takes in: moved inside the child, as below.
                if (outside && pointerEvents != 3 && mounter.hasHitSlop()) {
                    View slop = slopTarget(x, y);
                    if (slop != null && dispatchInside(slop, e)) return true;
                }
                if (outside) return false;
            }
        } else if (overflowTarget != null) {
            boolean handled = dispatchTo(overflowTarget, e);
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) overflowTarget = null;
            return handled;
        }
        if (action == MotionEvent.ACTION_DOWN && mounter.hasHitSlop()) {
            View target = slopTarget(e.getX(), e.getY());
            if (target != null) return dispatchInside(target, e);
        }
        if (action == MotionEvent.ACTION_DOWN) {
            downCover = coverAt(e.getX(), e.getY());
            offering = true;
            try {
                return super.dispatchTouchEvent(e);
            } finally {
                downCover = null;
                offering = false;
            }
        }
        return super.dispatchTouchEvent(e);
    }

    // While a DOWN is dispatched to the children: the topmost child at its point that takes touches there
    // ({@link #coverAt}), which the children under it leave it to.
    private View downCover;
    // While ViewGroup offers a DOWN to the children.
    private boolean offering;

    /**
     * Whether {@code v} is not where the DOWN being dispatched landed: under the sibling box it landed on, or skewed,
     * which ViewGroup does not know ({@link #overflowChild} gives it those that land where it shows).
     */
    static boolean covered(View v) {
        ViewParent parent = v.getParent();
        if (!(parent instanceof Box)) return false;
        if (((Box) parent).offering && Skew.of(v) != 0) return true;
        View cover = ((Box) parent).downCover;
        return cover != null && cover != v;
    }

    /**
     * The topmost child at ({@code x}, {@code y}) of this view, in the order ViewGroup offers a touch to its
     * children (by Z, then the later one), when it or a view inside it takes touches there
     * ({@link TouchTracker#deepest}): a box, text, image, scroll or stack view. The children that take none there
     * (pointerEvents none, box-none with nothing under the point, a transparent view as UIKit's hit test skips) are
     * passed over, as the touch goes on through them; null when the topmost other child is no NSH view.
     */
    private View coverAt(float x, float y) {
        int count = getChildCount();
        if (count < 2) return null;
        java.util.ArrayList<View> order = new java.util.ArrayList<>(count);
        for (int i = count - 1; i >= 0; i--) order.add(getChildAt(i));
        order.sort((a, b) -> Float.compare(b.getZ(), a.getZ()));
        for (View c : order) {
            if (c.getVisibility() != VISIBLE) continue;
            float[] pt = {x + getScrollX() - c.getLeft(), y + getScrollY() - c.getTop()};
            android.graphics.Matrix m = Skew.matrix(c);
            if (!m.isIdentity()) {
                android.graphics.Matrix inverse = new android.graphics.Matrix();
                if (m.invert(inverse)) inverse.mapPoints(pt);
            }
            if (pt[0] < 0 || pt[1] < 0 || pt[0] >= c.getWidth() || pt[1] >= c.getHeight()) continue;
            Decor clipped = Decor.of(c);
            if (clipped != null && clipped.clipsOut(c, pt[0], pt[1])) continue;
            if (!(c instanceof Node) || (c instanceof Box && ((Box) c).contentWrapper)) return null;
            if (c.getAlpha() <= 0.01f || TouchTracker.deepest(c, pt[0], pt[1]) == null) continue;
            return c;
        }
        return null;
    }

    /**
     * A touch in child {@code target}'s hit slop: moved inside the child, so
     * the regular dispatch delivers it (and the rest of the gesture) there.
     */
    private boolean dispatchInside(View target, MotionEvent e) {
        MotionEvent inside = MotionEvent.obtain(e);
        float x = clamp(e.getX(), target.getLeft() + 1, target.getRight() - 1);
        float y = clamp(e.getY(), target.getTop() + 1, target.getBottom() - 1);
        inside.offsetLocation(x - e.getX(), y - e.getY());
        boolean handled = super.dispatchTouchEvent(inside);
        inside.recycle();
        return handled;
    }

    /** Whether a child is skewed: ViewGroup looks for it where it would be without. */
    private boolean hasSkewedChild() {
        ViewGroup group = container();
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            if (Skew.of(group.getChildAt(i)) != 0) return true;
        }
        return false;
    }

    private boolean hasOverflowingChild() {
        ViewGroup group = container();
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (c instanceof Box && ((Box) c).overflow != null) return true;
        }
        return false;
    }

    /** ({@code x}, {@code y}) of this box in child {@code c}. */
    private float[] inChild(View c, float x, float y) {
        ViewGroup group = container();
        float[] pt = {x, y};
        if (group != this) {
            pt[0] -= group.getLeft();
            pt[1] -= group.getTop();
        }
        pt[0] += group.getScrollX() - c.getLeft();
        pt[1] += group.getScrollY() - c.getTop();
        android.graphics.Matrix m = Skew.matrix(c);
        if (!m.isIdentity()) {
            android.graphics.Matrix inverse = new android.graphics.Matrix();
            if (m.invert(inverse)) inverse.mapPoints(pt);
        }
        return pt;
    }

    /**
     * The topmost child to deliver a touch at ({@code x}, {@code y}) to
     * that ViewGroup would not: one whose overflow area holds it, or (with
     * {@code inBounds}) one that contains it. Null when a child above
     * contains the point (the regular dispatch delivers it).
     */
    private View overflowChild(float x, float y, boolean inBounds) {
        ViewGroup group = container();
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (c.getVisibility() != VISIBLE || c == shaderTexture || c == gpuTexture) continue;
            float[] pt = inChild(c, x, y);
            // Clipped out of the child: the point is for those under it.
            Decor clipped = Decor.of(c);
            if (clipped != null && clipped.clipsOut(c, pt[0], pt[1])) continue;
            if (pt[0] >= 0 && pt[1] >= 0 && pt[0] < c.getWidth() && pt[1] < c.getHeight()) {
                return inBounds || Skew.of(c) != 0 ? c : null;
            }
            if (c instanceof Box) {
                Box b = (Box) c;
                if (b.overflow != null && b.pointerEvents != 1 && b.pointerEvents != 3 && !b.clip
                        && b.overflow.contains(pt[0], pt[1])) return c;
            }
        }
        return null;
    }

    /** Delivers {@code e} (of this box) to child {@code c}, in its coordinates. */
    private boolean dispatchTo(View c, MotionEvent e) {
        ViewGroup group = container();
        MotionEvent local = MotionEvent.obtain(e);
        float dx = group.getScrollX() - c.getLeft(), dy = group.getScrollY() - c.getTop();
        if (group != this) {
            dx -= group.getLeft();
            dy -= group.getTop();
        }
        local.offsetLocation(dx, dy);
        android.graphics.Matrix m = Skew.matrix(c);
        if (!m.isIdentity()) {
            android.graphics.Matrix inverse = new android.graphics.Matrix();
            if (m.invert(inverse)) local.transform(inverse);
        }
        boolean handled = c.dispatchTouchEvent(local);
        local.recycle();
        return handled;
    }

    private static float clamp(float v, float min, float max) {
        return Math.max(min, Math.min(max, v));
    }

    /**
     * The child whose hit slop contains the point, where no child takes the touch: as UIKit's hit test passes
     * over the views that take none there (pointerEvents none, a backdrop or a ring drawn over the stage) on to
     * the view whose slop holds it.
     */
    private View slopTarget(float x, float y) {
        ViewGroup group = container();
        float ox = group == this ? 0 : group.getLeft(), oy = group == this ? 0 : group.getTop();
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (c != shaderTexture && c != gpuTexture && c.getVisibility() == VISIBLE && contains(c, x - ox, y - oy, null)
                    && takes(c, x - ox, y - oy)) return null;
        }
        for (int i = group.getChildCount() - 1; i >= 0; i--) {
            View c = group.getChildAt(i);
            if (!(c instanceof Node) || c.getVisibility() != VISIBLE) continue;
            float[] slop = mounter.hitSlop(((Node) c).nodeId());
            if (slop != null && contains(c, x - ox, y - oy, slop)) return c;
        }
        return null;
    }

    /**
     * Whether child {@code c}, or a view inside it, takes a touch at ({@code x}, {@code y}) of its parent. A view
     * that is no node (a native component's own view) is taken to.
     */
    private static boolean takes(View c, float x, float y) {
        if (!(c instanceof Node)) return true;
        float[] pt = {x - c.getLeft(), y - c.getTop()};
        android.graphics.Matrix m = Skew.matrix(c);
        if (!m.isIdentity()) {
            android.graphics.Matrix inverse = new android.graphics.Matrix();
            if (m.invert(inverse)) inverse.mapPoints(pt);
        }
        return TouchTracker.deepest(c, pt[0], pt[1]) != null;
    }

    private static boolean contains(View c, float x, float y, float[] slop) {
        float t = 0, r = 0, b = 0, l = 0;
        if (slop != null) {
            t = slop[0];
            r = slop[1];
            b = slop[2];
            l = slop[3];
        }
        float left = c.getLeft() + c.getTranslationX(), top = c.getTop() + c.getTranslationY();
        return x >= left - l && x < left + c.getWidth() + r && y >= top - t && y < top + c.getHeight() + b;
    }

    // --- Gestures ----------------------------------------------------------

    private float downRawX, downRawY;
    /** This touch never starts the pan: it went down away from an edge pan's edge, or its activation failed. */
    private boolean panRefused;
    /** Where the press went down (for the ripple). */
    private float pressX, pressY;
    /** The touch, for the press events' payload. */
    private final Mounter.PressAt at = new Mounter.PressAt();
    private boolean panning, tracking, pressedIn, longPressed;
    /** A scroll view hands this box the touch it took itself (`ScrollBox.forwardPress`). */
    boolean fromScroll;

    /** Its pan is in progress. */
    boolean panning() {
        return panning;
    }
    /**
     * A JS responder inside kept this touch (`onResponderGrant` returned true): this view's pan does not start until
     * the next touch, even if the responder lets go first (it would start with the whole drag so far, jumping).
     */
    private boolean jsBlocked;
    /** The translation of the pan in progress, in px, for ending it when a responder inside takes the touches. */
    private float panDx, panDy;
    private VelocityTracker velocity;
    /** The pressable box around this pan gate its touch is handed to ({@link #forwardTap}). */
    private Box tapTarget;
    private final Runnable longPress = this::onLongPress;
    /** Handles the taps of this long-press-only box's touch ({@link LongOnly}). */
    private final LongOnly longOnly = new LongOnly(this);
    private final Runnable pressIn = this::onPressIn;
    /** Two-finger gesture: start span / angle, last values for velocity. */
    private boolean transforming;
    private float startSpan, startAngle, lastScale, lastAngle;
    private long lastTime;
    private float scaleVelocity, angleVelocity;

    private boolean wants(int kind) {
        return (events & (1L << kind)) != 0;
    }

    private boolean pressable() {
        return mounter.handlesPress(id);
    }

    private boolean pannable() {
        return wants(Native.PAN_START) || wants(Native.PAN_END) || mounter.hasPan(id);
    }

    /** A detented sheet's pan can share a vertical drag with its scroll view while enabled. */
    boolean sharesSheetScroll() {
        return sheetScrollHandoff && panAxis == 2;
    }

    private boolean twoFinger() {
        return pinchable || rotatable || wants(Native.PINCH_START) || wants(Native.PINCH_END)
                || wants(Native.ROTATION_START) || wants(Native.ROTATION_END);
    }

    private void onLongPress() {
        if (tracking && !panning) {
            if (!pressedIn) onPressIn();
            longPressed = true;
            longOnly.longPressed();
            mounter.press(id, Native.LONG_PRESS, this, at);
        }
    }

    private void onPressIn() {
        if (pressedIn || !tracking) return;
        pressedIn = true;
        if (wants(Native.PRESS_IN)) mounter.press(id, Native.PRESS_IN, this, at);
        mounter.pressFeedback(this, id, true, pressX, pressY);
    }

    private void pressOut() {
        removeCallbacks(pressIn);
        removeCallbacks(longPress);
        if (!pressedIn) return;
        pressedIn = false;
        if (wants(Native.PRESS_OUT)) mounter.press(id, Native.PRESS_OUT, this, at);
        mounter.pressFeedback(this, id, false, pressX, pressY);
    }

    /**
     * A responder inside took the touch (`SetJsResponder`): this view's press ends here, with no long press or
     * press after it, as iOS cancels the press recognizers around a responder.
     */
    void cancelPress() {
        if (!tracking) return;
        tracking = false;
        pressOut();
    }

    /**
     * A blocking responder inside took the touch (`SetJsResponder`): this view's pan does not start, and one that
     * started before the grant came back from JS is cancelled, as iOS disables the pans around a responder.
     */
    void blockPan() {
        jsBlocked = true;
        if (!panning) return;
        panning = false;
        float density = mounter.density;
        mounter.pan(id, 3, panDx / density, panDy / density, 0, 0, this, downRawX, downRawY);
    }

    /** Whether a scroll view may still take this touch for a scroll. */
    private boolean insideScrollView() {
        for (ViewParent p = getParent(); p != null; p = p.getParent()) {
            if (p instanceof ScrollView || p instanceof HorizontalScrollView) return true;
        }
        return false;
    }

    private void track(MotionEvent e) {
        if (velocity == null) return;
        MotionEvent screen = MotionEvent.obtain(e);
        screen.setLocation(e.getRawX(), e.getRawY());
        velocity.addMovement(screen);
        screen.recycle();
    }

    /**
     * Whether this view, on the path of a touch in a scroll view around it, pans for a drag by ({@code dx},
     * {@code dy}) px: {@link #takesPan}, except for a content wrapper, which shares its box's id but never handles
     * touches itself.
     *
     * @param dx the drag along x, px
     * @param dy the drag along y, px
     * @return whether this view's pan would take the drag
     */
    boolean takesPanInside(float dx, float dy) {
        return !contentWrapper && takesPan(dx, dy);
    }

    /**
     * Whether this view's pan waits for its `panActivation` to decide, which may still fail for the touch.
     *
     * @return whether the pan has a `panActivation`
     */
    boolean panGated() {
        return mounter.panActivation(id) != null;
    }

    /** Whether this view's pan would start for a drag by ({@code dx}, {@code dy}) px (a scroll view inside asks). */
    boolean takesPan(float dx, float dy) {
        if (!pannable() || panRefused) return false;
        float[] a = mounter.panActivation(id);
        if (a == null) return panStarts(dx, dy, 0);
        float d = mounter.density;
        return TouchTracker.mayActivate(a, dx / d, dy / d);
    }

    /**
     * Whether a movement of (dx, dy) px starts this view's pan: past the slop, along its axis, or as its
     * `panActivation` decides when it has one (once that fails, never for this touch).
     */
    private boolean panStarts(float dx, float dy, float slop) {
        if (panRefused || Math.hypot(dx, dy) <= slop) return false;
        float[] a = mounter.panActivation(id);
        if (a != null) {
            float d = mounter.density;
            Boolean decision = TouchTracker.decideActivation(a, dx / d, dy / d);
            if (decision == null) return false;
            panRefused = !decision;
            return decision;
        }
        if (panAxis == 1) return Math.abs(dx) > Math.abs(dy);
        if (panAxis == 2) return Math.abs(dy) > Math.abs(dx);
        return true;
    }

    /**
     * A finger went down at the screen point ({@code rawX}, {@code rawY}): away from the edge of an edge pan
     * (`PanActivation::edge`), the pan does not start for this touch.
     */
    private void panDown(float rawX, float rawY) {
        downRawX = rawX;
        downRawY = rawY;
        jsBlocked = false;
        float[] a = mounter.panActivation(id);
        panRefused = a != null && !TouchTracker.startsAt(a, this, rawX, rawY, mounter.density);
    }

    /**
     * Whether a scroll view inside {@code v} that took this touch's DOWN (at {@code downTime}) can move for this
     * drag: the drag is its scroll, and the pan takes only what it cannot (a sheet's list scrolls; at its top, a drag
     * down moves the sheet). A scroll view under a button that took the touch does not count. iOS shares the touch
     * the same way, with the scroll views between the touched view and the pan (`pan_touch`, `pan_scroll_handoff`).
     */
    private static boolean scrollTakes(View v, long downTime, float dx, float dy) {
        if (!(v instanceof ViewGroup)) return false;
        ViewGroup g = (ViewGroup) v;
        for (int i = g.getChildCount() - 1; i >= 0; i--) {
            View c = g.getChildAt(i);
            if (c.getVisibility() != VISIBLE) continue;
            if (c instanceof ScrollBox) {
                // A scroll view the touch did not go to: nor did it go to anything inside.
                if (!((ScrollBox) c).took(downTime)) continue;
                if (((ScrollBox) c).scrolls(dx, dy)) return true;
            }
            if (scrollTakes(c, downTime, dx, dy)) return true;
        }
        return false;
    }

    @Override
    public boolean onInterceptTouchEvent(MotionEvent e) {
        if (contentWrapper) return false;
        if (pointerEvents == 3) return true;
        int action = e.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) panDown(e.getRawX(), e.getRawY());
        if (action == MotionEvent.ACTION_POINTER_DOWN && twoFinger() && e.getPointerCount() == 2) {
            // A second finger: take over from the child for pinch / rotation.
            tracking = false;
            return true;
        }
        // Take over a drag that starts on a child (e.g. the card's label).
        if (pannable() && action == MotionEvent.ACTION_MOVE && !panning && !jsBlocked) {
            float slop = ViewConfiguration.get(getContext()).getScaledTouchSlop();
            float dx = e.getRawX() - downRawX, dy = e.getRawY() - downRawY;
            if (panStarts(dx, dy, slop) && !scrollTakes(this, e.getDownTime(), dx, dy)) {
                panDx = dx;
                panDy = dy;
                // The DOWN went to the child: the pan starts with this move
                // (which onTouchEvent never sees), so a quick flick still
                // pans and ends.
                tracking = false;
                if (velocity != null) velocity.recycle();
                velocity = VelocityTracker.obtain();
                track(e);
                panning = true;
                getParent().requestDisallowInterceptTouchEvent(true);
                float density = mounter.density;
                mounter.pan(id, 0, dx / density, dy / density, 0, 0, this, downRawX, downRawY);
                return true;
            }
        }
        return false;
    }

    @SuppressLint("ClickableViewAccessibility")
    @Override
    public boolean onTouchEvent(MotionEvent e) {
        if (contentWrapper) return false;
        if (pointerEvents == 2) return false;
        boolean pressable = pressable(), pannable = pannable(), twoFinger = twoFinger();
        if (!pressable && !pannable && !twoFinger) {
            // A pan gate keeps the touches that go down on it, as UIKit's hit test gives them to it: left untaken, the
            // down falls through to a scroll view under it (a chat's composer over its messages), which then scrolls.
            if (mounter.panActivation(id) != null) {
                forwardTap(e);
                return true;
            }
            // Interactive glass shows the press and leaves the touch to the views around it, as any box does.
            if (e.getActionMasked() == MotionEvent.ACTION_DOWN && decor.pressesGlass()) {
                mounter.holdGlass(decor.glass, e.getX(), e.getY());
            }
            return false;
        }
        float density = mounter.density;
        if (pressable) at.track(e);
        if (pressable) longOnly.forward(e, mounter.handlesTap(id), mounter);
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                panDown(e.getRawX(), e.getRawY());
                tracking = true;
                pressedIn = false;
                longPressed = false;
                panning = false;
                transforming = false;
                if (velocity != null) velocity.recycle();
                velocity = VelocityTracker.obtain();
                track(e);
                pressX = e.getX();
                pressY = e.getY();
                if (pressable) {
                    if (fromScroll || insideScrollView()) postDelayed(pressIn, ViewConfiguration.getTapTimeout());
                    else onPressIn();
                    if (wants(Native.LONG_PRESS)) postDelayed(longPress, mounter.longPressDelay(id));
                }
                return true;
            case MotionEvent.ACTION_POINTER_DOWN:
                if (twoFinger && e.getPointerCount() == 2) {
                    tracking = false;
                    pressOut();
                    startTransform(e);
                }
                return true;
            case MotionEvent.ACTION_MOVE: {
                track(e);
                if (transforming && e.getPointerCount() >= 2) {
                    moveTransform(e, 1);
                    return true;
                }
                float dx = e.getRawX() - downRawX, dy = e.getRawY() - downRawY;
                float slop = ViewConfiguration.get(getContext()).getScaledTouchSlop();
                if (!panning && pannable && !jsBlocked && panStarts(dx, dy, slop)) {
                    panning = true;
                    tracking = false;
                    pressOut();
                    getParent().requestDisallowInterceptTouchEvent(true);
                    panDx = dx;
                    panDy = dy;
                    mounter.pan(id, 0, dx / density, dy / density, 0, 0, this, downRawX, downRawY);
                } else if (panning) {
                    panDx = dx;
                    panDy = dy;
                    mounter.pan(id, 1, dx / density, dy / density, 0, 0, this, downRawX, downRawY);
                } else if (tracking && !inside(e)) {
                    tracking = false;
                    pressOut();
                }
                return true;
            }
            case MotionEvent.ACTION_POINTER_UP:
                if (transforming && e.getPointerCount() == 2) endTransform(2);
                return true;
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_CANCEL: {
                boolean up = e.getActionMasked() == MotionEvent.ACTION_UP;
                if (transforming) endTransform(up ? 2 : 3);
                if (panning) {
                    track(e);
                    velocity.computeCurrentVelocity(1000);
                    float dx = e.getRawX() - downRawX, dy = e.getRawY() - downRawY;
                    // Velocity in the parent's space, like the translation.
                    mounter.pan(id, up ? 2 : 3, dx / density, dy / density,
                            velocity.getXVelocity() / density, velocity.getYVelocity() / density,
                            this, downRawX, downRawY);
                } else if (up && tracking) {
                    if (!pressedIn) onPressIn();
                    boolean press = !longPressed && wants(Native.PRESS);
                    pressOut();
                    if (press) mounter.press(id, Native.PRESS, this, at);
                }
                pressOut();
                panning = false;
                tracking = false;
                if (velocity != null) {
                    velocity.recycle();
                    velocity = null;
                }
                return true;
            }
        }
        return true;
    }

    /**
     * A pan gate's touch, handed to the nearest pressable box around it, which the gate took the down from: until the
     * gate activates or the finger passes the touch slop, so a tap presses that box, as UIKit's press recognizers
     * around a view see its touches.
     */
    private void forwardTap(MotionEvent e) {
        int action = e.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) {
            tapTarget = null;
            downRawX = e.getRawX();
            downRawY = e.getRawY();
            for (ViewParent p = getParent(); p instanceof View; p = p.getParent()) {
                if (p instanceof Box && ((Box) p).pressable()) {
                    tapTarget = (Box) p;
                    break;
                }
            }
        }
        Box target = tapTarget;
        if (target == null) return;
        boolean ends = action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL;
        boolean leaves = action == MotionEvent.ACTION_POINTER_DOWN || action == MotionEvent.ACTION_MOVE
                && (mounter.activeGate() == this || Math.hypot(e.getRawX() - downRawX, e.getRawY() - downRawY)
                        > ViewConfiguration.get(getContext()).getScaledTouchSlop());
        if (leaves || ends) tapTarget = null;
        // A pannable box that intercepted the drag (this view got the cancel) handles the touch itself now.
        if ((leaves || action == MotionEvent.ACTION_CANCEL) && target.panning) return;
        if (!leaves && !ends && action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_MOVE) return;
        MotionEvent local = MotionEvent.obtain(e);
        if (leaves) local.setAction(MotionEvent.ACTION_CANCEL);
        android.graphics.Matrix m = new android.graphics.Matrix();
        for (View v = this; v != target; ) {
            View p = (View) v.getParent();
            m.postConcat(Skew.matrix(v));
            m.postTranslate(v.getLeft() - p.getScrollX(), v.getTop() - p.getScrollY());
            v = p;
        }
        local.transform(m);
        target.onTouchEvent(local);
        local.recycle();
    }

    /**
     * The taps of a view that listens only to `onLongPress`: as a long press recognizer on the Web, iOS and Android
     * takes no taps from the views around it, its touch goes on to the nearest box outwards that listens to taps, which
     * gets its presses, and the view keeps the long press. The long press cancels that box's press.
     */
    static final class LongOnly {
        private final View view;
        private Box target;

        LongOnly(View view) {
            this.view = view;
        }

        void forward(MotionEvent e, boolean taps, Mounter mounter) {
            int action = e.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) {
                target = null;
                if (taps) return;
                for (ViewParent p = view.getParent(); p instanceof View; p = p.getParent()) {
                    if (p instanceof Box && mounter.handlesTap(((Box) p).id)) {
                        target = (Box) p;
                        break;
                    }
                }
            }
            Box to = target;
            if (to == null) return;
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) target = null;
            // A box that intercepted the drag (this view got the cancel) handles the touch itself now.
            if (action == MotionEvent.ACTION_CANCEL && to.panning) return;
            if (action != MotionEvent.ACTION_DOWN && action != MotionEvent.ACTION_MOVE
                    && action != MotionEvent.ACTION_UP && action != MotionEvent.ACTION_CANCEL) return;
            send(to, e, action);
        }

        /** The view's long press fired: the taps' box gets no press. */
        void longPressed() {
            Box to = target;
            target = null;
            if (to == null) return;
            long now = android.os.SystemClock.uptimeMillis();
            MotionEvent cancel = MotionEvent.obtain(now, now, MotionEvent.ACTION_CANCEL, 0, 0, 0);
            to.onTouchEvent(cancel);
            cancel.recycle();
        }

        private void send(Box to, MotionEvent e, int action) {
            MotionEvent local = MotionEvent.obtain(e);
            local.setAction(action);
            android.graphics.Matrix m = new android.graphics.Matrix();
            for (View v = view; v != to; ) {
                View p = (View) v.getParent();
                m.postConcat(Skew.matrix(v));
                m.postTranslate(v.getLeft() - p.getScrollX(), v.getTop() - p.getScrollY());
                v = p;
            }
            local.transform(m);
            to.onTouchEvent(local);
            local.recycle();
        }
    }

    /** Whether the finger is still over the view (with a margin). */
    private boolean inside(MotionEvent e) {
        float margin = 20 * mounter.density;
        return e.getX() >= -margin && e.getY() >= -margin
                && e.getX() <= getWidth() + margin && e.getY() <= getHeight() + margin;
    }

    private static float span(MotionEvent e) {
        return (float) Math.hypot(e.getX(1) - e.getX(0), e.getY(1) - e.getY(0));
    }

    private static float angle(MotionEvent e) {
        return (float) Math.toDegrees(Math.atan2(e.getY(1) - e.getY(0), e.getX(1) - e.getX(0)));
    }

    private void startTransform(MotionEvent e) {
        transforming = true;
        startSpan = Math.max(1, span(e));
        startAngle = angle(e);
        lastScale = 1;
        lastAngle = 0;
        lastTime = e.getEventTime();
        scaleVelocity = angleVelocity = 0;
        getParent().requestDisallowInterceptTouchEvent(true);
        if (pinchable || wants(Native.PINCH_START)) mounter.transformGesture(id, false, 0, 1, 0);
        if (rotatable || wants(Native.ROTATION_START)) mounter.transformGesture(id, true, 0, 0, 0);
    }

    private void moveTransform(MotionEvent e, int state) {
        float scale = span(e) / startSpan;
        float angle = angle(e) - startAngle;
        if (angle > 180) angle -= 360;
        if (angle < -180) angle += 360;
        float dt = Math.max(1, e.getEventTime() - lastTime) / 1000f;
        scaleVelocity = (scale - lastScale) / dt;
        angleVelocity = (angle - lastAngle) / dt;
        lastScale = scale;
        lastAngle = angle;
        lastTime = e.getEventTime();
        if (pinchable || wants(Native.PINCH_END)) mounter.transformGesture(id, false, state, scale, scaleVelocity);
        if (rotatable || wants(Native.ROTATION_END)) mounter.transformGesture(id, true, state, angle, angleVelocity);
    }

    private void endTransform(int state) {
        if (!transforming) return;
        transforming = false;
        if (pinchable || wants(Native.PINCH_END)) mounter.transformGesture(id, false, state, lastScale, scaleVelocity);
        if (rotatable || wants(Native.ROTATION_END)) mounter.transformGesture(id, true, state, lastAngle, angleVelocity);
    }

    /** TalkBack's double tap (and `performClick`) presses the view. */
    @Override
    public boolean performClick() {
        super.performClick();
        if (wants(Native.PRESS)) mounter.event(id, Native.PRESS);
        return true;
    }
}
