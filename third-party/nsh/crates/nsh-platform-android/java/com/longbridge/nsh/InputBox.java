package com.longbridge.nsh;

import android.annotation.SuppressLint;
import android.content.Context;
import android.graphics.drawable.ColorDrawable;
import android.os.Build;
import android.text.Editable;
import android.text.InputFilter;
import android.text.InputType;
import android.text.Layout;
import android.text.Spanned;
import android.text.TextWatcher;
import android.text.method.ArrowKeyMovementMethod;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputConnectionWrapper;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;
import android.widget.FrameLayout;
import java.text.BreakIterator;

/** `<input>`: an EditText inside a container that carries the decoration. */
@SuppressLint("ViewConstructor")
final class InputBox extends FrameLayout implements Node {
    final Mounter mounter;
    final int id;
    final Decor decor = new Decor();

    // `clipPath`: what it draws shows, and touches reach it and its
    // children, only inside it (`Decor.drawClipped`, `Decor.clipsOut`).
    @Override
    public void draw(android.graphics.Canvas canvas) {
        decor.drawClipped(canvas, this, () -> super.draw(canvas));
    }

    /** An outer box shadow draws outside the bounds, and compositing the
     * view at alpha < 1 into the bounds-clipped offscreen buffer would cut
     * it; such a view reports no overlapping rendering, so the alpha
     * applies per draw op and the shadow fades with the content. */
    @Override
    public boolean hasOverlappingRendering() {
        return !decor.hasOuterShadows();
    }

    final EditText edit;
    /** Edits reported to the engine. */
    int count;
    /** The text as last reported or set. */
    private String known = "";
    private boolean multiline;
    private boolean selectOnFocus;

    boolean multiline() {
        return multiline;
    }

    /** Not `readOnly`: the user (and `insertText`) can edit it. */
    private boolean editable = true;
    /** What return does (`submitBehavior`, resolved by the core; encode.rs's codes). */
    private static final int SUBMIT_AND_BLUR = 1, NEWLINE = 2;
    private int submit = SUBMIT_AND_BLUR;
    private boolean applying;
    private boolean configured;
    /** The input type of the last props ({@link InputType}). */
    private int inputType;
    /** {@link #configure} gives the focus back to the EditText, which has kept it for the app. */
    private boolean refocusing;

    /** It has had its first props (an `autoFocus` then focuses it). */
    boolean isConfigured() {
        return configured;
    }
    /** The composition last seen (`onCompositionChange` reports its changes). */
    private boolean inComposition;
    private String composed = "";
    /**
     * A value JS set during a composition, applied when it ends: setting the
     * text restarts the input method, which commits the pre-edit text.
     */
    private String pendingText;
    private int pendingCount;
    /** Inside the text watcher, where replacing the text would corrupt the IME's edit. */
    private boolean watching;
    /** `pasteBehavior` is `"insert"`: a paste inserts its text. */
    boolean pasteInserts = true;
    /** `pasteMaxSize`: the largest pasted file read, in bytes (-1: any up to {@code Integer.MAX_VALUE}). */
    int pasteMaxSize = -1;
    /** The EditText's own floating text toolbar (its selection or insertion action mode), while it is open. */
    private android.view.ActionMode textActions;
    /** Whether the EditText shows a vertical scroll bar of its own by default. */
    private final boolean defaultVerticalBar;
    /** Platform hint colors before any explicit `placeholderTextColor` override. */
    private final android.content.res.ColorStateList defaultHintColors;
    /**
     * A bar of the app's follows the text (`InputConfig::report_scroll`):
     * how far the text scrolled is reported to the engine.
     */
    private boolean reportsScroll;
    /** What was last reported (px): offset, text height, viewport width and height; -1 for nothing. */
    private int reportedY = -1, reportedContent = -1, reportedWidth = -1, reportedHeight = -1;
    /** `pointerEvents` (`Box`'s codes): `none` and `box-none` let touches through to the views below. */
    int pointerEvents;

    /** Press handling, once the input listens to presses. */
    Pressable press;

    /**
     * A touch that went down on the padding: how far its events move to land in the field, the same for each of
     * them until it lifts, so the field sees the whole touch where it went down (a finger's small moves stay in it).
     */
    private boolean padTouch;
    private float padDx, padDy;

    @Override
    public boolean dispatchTouchEvent(MotionEvent e) {
        // No target (an editor's hidden input at its caret, over the
        // selection's handles): the touch goes to the views below. It
        // still takes focus and typed text.
        if (pointerEvents == 1 || pointerEvents == 2) return false;
        // Where its clip path cuts it away, the touch goes to the views below.
        if (e.getActionMasked() == MotionEvent.ACTION_DOWN && decor.clipsOut(this, e.getX(), e.getY())) return false;
        // Under a sibling box that takes touches there, the touch is that box's (Box.covered).
        if (e.getActionMasked() == MotionEvent.ACTION_DOWN && Box.covered(this)) return false;
        int action = e.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) {
            // A touch on the padding is the field's, at the nearest point
            // in it, as on the other platforms: the field takes the focus
            // and the caret, and no view around hears a press.
            padTouch = !onField(e.getX(), e.getY());
            padDx = clamp(e.getX(), edit.getLeft(), edit.getRight() - 1) - e.getX();
            padDy = clamp(e.getY(), edit.getTop(), edit.getBottom() - 1) - e.getY();
        }
        boolean handled;
        if (padTouch) {
            MotionEvent inside = MotionEvent.obtain(e);
            inside.offsetLocation(padDx, padDy);
            handled = super.dispatchTouchEvent(inside);
            inside.recycle();
        } else {
            handled = super.dispatchTouchEvent(e);
        }
        if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) padTouch = false;
        // After the field: its press comes after the focus a tap gives it.
        if (press != null) press.onTouchEvent(e);
        return handled;
    }

    /**
     * A finger that explores the padding for a screen reader finds the field, as a touch there does: the box is no
     * element of its own ({@link A11y#element}).
     */
    @Override
    protected boolean dispatchHoverEvent(MotionEvent e) {
        boolean explores = e.isFromSource(InputDevice.SOURCE_TOUCHSCREEN)
                && e.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER;
        if (!explores || pointerEvents == 1 || pointerEvents == 2) return super.dispatchHoverEvent(e);
        MotionEvent inside = MotionEvent.obtain(e);
        inside.offsetLocation(clamp(e.getX(), edit.getLeft(), edit.getRight() - 1) - e.getX(),
                clamp(e.getY(), edit.getTop(), edit.getBottom() - 1) - e.getY());
        boolean handled = super.dispatchHoverEvent(inside);
        inside.recycle();
        return handled;
    }

    /** Whether ({@code x}, {@code y}) is on the field, not on the padding around it. */
    private boolean onField(float x, float y) {
        return x >= edit.getLeft() && x < edit.getRight() && y >= edit.getTop() && y < edit.getBottom();
    }

    private static float clamp(float v, float min, float max) {
        return Math.max(min, Math.min(max, v));
    }

    InputBox(Context context, Mounter mounter, int id) {
        super(context);
        this.mounter = mounter;
        this.id = id;
        setBackground(decor);
        edit = new EditText(context) {
            @Override
            protected void onAttachedToWindow() {
                super.onAttachedToWindow();
                // A detached navigation screen may already have a text layout,
                // with Editor's selection controllers disabled for lack of a window.
                // Reapplying the current break strategy discards that layout so the
                // next measure refreshes the controllers under the attached window,
                // without replacing editable text or changing textIsSelectable.
                if (getLayout() != null) setBreakStrategy(getBreakStrategy());
            }

            /**
             * A disabled field refuses the focus of a tap too: the core would take it off again, but the app would
             * hear both.
             */
            @Override
            public boolean requestFocus(int direction, android.graphics.Rect from) {
                return !mounter.disabled(InputBox.this) && super.requestFocus(direction, from);
            }

            @Override
            public boolean onKeyUp(int code, android.view.KeyEvent event) {
                // The up of an Enter whose down submitted another field (focus
                // moved meanwhile) must not advance focus again.
                if (code == android.view.KeyEvent.KEYCODE_ENTER && submit != NEWLINE) return true;
                return super.onKeyUp(code, event);
            }

            @Override
            public boolean onKeyDown(int code, android.view.KeyEvent event) {
                // Hardware keys, and keys the keyboard sends as key events.
                if (code == android.view.KeyEvent.KEYCODE_DEL) key("Backspace");
                else if (code == android.view.KeyEvent.KEYCODE_ENTER) key("Enter");
                else if (event.getUnicodeChar() != 0) key(String.valueOf((char) event.getUnicodeChar()));
                return super.onKeyDown(code, event);
            }

            @Override
            public void getFocusedRect(android.graphics.Rect r) {
                // Android's directional search measures the views it could go to by this too, and TextView answers
                // with the caret, a sliver at one side: a wide control beyond the field came out nearer, so an arrow
                // skipped the field. Only a focused field is where its caret is.
                if (isFocused()) super.getFocusedRect(r);
                else getDrawingRect(r);
            }

            @Override
            public boolean onCheckIsTextEditor() {
                return editable && super.onCheckIsTextEditor();
            }

            @Override
            public InputConnection onCreateInputConnection(EditorInfo info) {
                if (!editable) return null;
                InputConnection connection = super.onCreateInputConnection(info);
                // TextView hides the action key of multiline inputs; one that
                // submits shows it, as React Native does.
                if (multiline && submit != NEWLINE) info.imeOptions &= ~EditorInfo.IME_FLAG_NO_ENTER_ACTION;
                // In landscape an input method may otherwise go full screen,
                // its own edit box covering the app (its layout, accessory
                // view and action key with it), as Compose's and Flutter's
                // fields keep it from doing.
                info.imeOptions |= EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN;
                return connection == null ? null : new KeyConnection(connection);
            }

            @Override
            protected void onSelectionChanged(int start, int end) {
                super.onSelectionChanged(start, end);
                if (!applying && mounter != null && mounter.wants(InputBox.this.id, Native.SELECTION_CHANGE)) {
                    mounter.eventMap(InputBox.this.id, Native.SELECTION_CHANGE, new String[] {"start", "end"},
                            new Object[] {(double) start, (double) end});
                }
                // Called while the EditText is made, before `edit` is set.
                reportCaret(this);
            }

            @Override
            public boolean onDragEvent(android.view.DragEvent event) {
                // Files go to the file drop destination around the input
                // (`FileDrops`), never in as their content URIs' text.
                if (event.getAction() == android.view.DragEvent.ACTION_DRAG_STARTED
                        && FileDrops.offersFiles(event.getClipDescription())) {
                    return false;
                }
                return super.onDragEvent(event);
            }

            @Override
            public boolean onTextContextMenuItem(int item) {
                if (item != android.R.id.paste && item != android.R.id.pasteAsPlainText) {
                    return super.onTextContextMenuItem(item);
                }
                // Before Android 12 a paste comes here (the menu, Ctrl+V);
                // from then on `receiveContent` hears it.
                boolean done = false;
                if (Build.VERSION.SDK_INT < 31) {
                    android.content.ClipboardManager board = (android.content.ClipboardManager)
                            getContext().getSystemService(Context.CLIPBOARD_SERVICE);
                    android.content.ClipData clip = board == null ? null : board.getPrimaryClip();
                    if (clip != null && pasted(clip)) {
                        if (!pasteInserts) {
                            done = true;
                        } else if (holdsUris(clip)) {
                            // As `receiveContent` does from Android 12 on: the files were
                            // reported, and only the text goes in, never a file's content.
                            String t = textWithoutUris(clip);
                            if (!t.isEmpty()) insertText(t);
                            done = true;
                        }
                    }
                }
                if (!done) done = super.onTextContextMenuItem(item);
                // TextView ends its toolbar when an edit changes the text, so
                // a paste of text closes it; one whose content was taken
                // without inserting anything (an image `onPaste` received,
                // `pasteBehavior="report"`) leaves the text, and the toolbar
                // with Paste on it, as they were. A paste ends it either way.
                finishTextActions();
                return done;
            }

            @Override
            protected void onScrollChanged(int left, int top, int oldLeft, int oldTop) {
                super.onScrollChanged(left, top, oldLeft, oldTop);
                reportCaret(this);
                if (reportsScroll) reportScroll();
            }

            @Override
            protected void onSizeChanged(int w, int h, int oldW, int oldH) {
                super.onSizeChanged(w, h, oldW, oldH);
                // The text wraps again once laid out at the new size.
                post(() -> {
                    reportCaret(this);
                    if (reportsScroll) reportScroll();
                });
            }

            @Override
            protected void onLayout(boolean changed, int left, int top, int right, int bottom) {
                super.onLayout(changed, left, top, right, bottom);
                if (reportsScroll) reportScroll();
            }

            @Override
            protected void onTextChanged(CharSequence text, int start, int before, int after) {
                super.onTextChanged(text, start, before, after);
                // The text's height is known once it is laid out again.
                if (reportsScroll) post(InputBox.this::reportScroll);
            }
        };
        edit.setBackground(new ColorDrawable(0));
        edit.setPadding(0, 0, 0, 0);
        edit.setIncludeFontPadding(false);
        // The line's height from its own font, as Text's StaticLayout has it:
        // fallback fonts' taller metrics (HyperOS's sans-serif has them) would
        // put the centered text above the middle of the field.
        if (Build.VERSION.SDK_INT >= 28) edit.setFallbackLineSpacing(false);
        if (Build.VERSION.SDK_INT >= 35) edit.setLocalePreferredLineHeightForMinimumUsed(false);
        defaultVerticalBar = edit.isVerticalScrollBarEnabled();
        defaultHintColors = edit.getHintTextColors();
        edit.addTextChangedListener(new TextWatcher() {
            @Override
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {}

            @Override
            public void onTextChanged(CharSequence s, int start, int before, int count) {}

            @Override
            public void afterTextChanged(Editable s) {
                if (applying) return;
                // Reconfiguring (filters, input type) sets the same text
                // again: only real edits count.
                String text = s.toString();
                // A composition that starts or changes is reported before
                // the text holding it, one that ends after the text it
                // committed, as browsers order them.
                boolean composingNow = BaseInputConnection.getComposingSpanStart(s) >= 0;
                watching = true;
                try {
                    if (composingNow) syncComposition();
                    if (!text.equals(known)) {
                        known = text;
                        InputBox.this.count++;
                        mounter.event(id, Native.CHANGE_TEXT, text, InputBox.this.count, 0, 0);
                    }
                    if (!composingNow) syncComposition();
                } finally {
                    watching = false;
                }
            }
        });
        edit.setOnEditorActionListener((v, action, event) -> {
            // A hardware Enter inserts a line break where return does, and
            // with Shift or Alt in any multiline input.
            if (multiline && event != null
                    && (submit == NEWLINE || event.isShiftPressed() || event.isAltPressed())) return false;
            // The keyboard's action key (a hardware Enter reported its key).
            if (event == null) key("Enter");
            // A hardware Enter reports its down and its up: act once. (The up
            // would otherwise reach the next field, focused meanwhile.)
            if (event != null && event.getAction() != android.view.KeyEvent.ACTION_DOWN) return true;
            submit();
            return true;
        });
        edit.setOnFocusChangeListener((v, focused) -> {
            if (!focused) {
                // A composition does not outlive the focus: what was composed
                // stays, committed (the keyboard may not say so).
                edit.clearComposingText();
                syncComposition();
            } else if (!editable) {
                hideKeyboard();
            }
            // Moving to the activity made again: the field keeps the focus for the app.
            if (mounter != null && mounter.moving) return;
            // A focused `readonly` field made editable: the EditText drops the focus and takes it back
            // (`configure`), while for the app it never left.
            if (refocusing) return;
            reportFocus(focused);
        });
        addView(edit, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
        // Keeps the EditText's toolbar at hand for a paste to end
        // (`finishTextActions`); its items and their handling stay TextView's.
        android.view.ActionMode.Callback textActionsTracker = new android.view.ActionMode.Callback() {
            @Override
            public boolean onCreateActionMode(android.view.ActionMode m, android.view.Menu menu) {
                textActions = m;
                return true;
            }

            @Override
            public boolean onPrepareActionMode(android.view.ActionMode m, android.view.Menu menu) {
                return true;
            }

            @Override
            public boolean onActionItemClicked(android.view.ActionMode m, android.view.MenuItem item) {
                return false;
            }

            @Override
            public void onDestroyActionMode(android.view.ActionMode m) {
                if (textActions == m) textActions = null;
            }
        };
        edit.setCustomSelectionActionModeCallback(textActionsTracker);
        edit.setCustomInsertionActionModeCallback(textActionsTracker);
        if (Build.VERSION.SDK_INT >= 31) {
            InputContent.install(edit, this);
        }
    }

    /**
     * Reports what {@code clip} holds (`onPaste`), if the app listens: its text,
     * its files' bytes (images and documents, opened from their content URIs as
     * the user pastes and read by the engine into native memory; one larger
     * than {@link #pasteMaxSize} or than memory holds is not read, only its
     * name, type and size reported) and local files' URLs. True when it
     * reported.
     */
    boolean pasted(android.content.ClipData clip) {
        if (!mounter.wants(id, Native.PASTE)) return false;
        java.util.ArrayList<Picker.Opened> files = new java.util.ArrayList<>();
        try {
            pasted(clip, files);
        } finally {
            Picker.Opened.closeAll(files);
        }
        return true;
    }

    /**
     * {@link #pasted(android.content.ClipData)}, the files it opens kept in {@code files} for it to close. An item
     * with a content URI is a file (a document copied in a file manager, a text file too), reported with its name and
     * type rather than as its text; one that cannot be opened as a file (a contact's row) gives its text, as before.
     */
    private void pasted(android.content.ClipData clip, java.util.ArrayList<Picker.Opened> files) {
        StringBuilder text = new StringBuilder();
        java.util.ArrayList<String> uris = new java.util.ArrayList<>();
        android.content.ContentResolver resolver = getContext().getContentResolver();
        for (int i = 0; i < clip.getItemCount(); i++) {
            android.content.ClipData.Item item = clip.getItemAt(i);
            android.net.Uri uri = item.getUri();
            if (uri == null) {
                CharSequence t = item.coerceToText(getContext());
                if (t != null) text.append(t);
                continue;
            }
            if ("file".equals(uri.getScheme())) {
                uris.add(uri.toString());
                continue;
            }
            String type = resolver.getType(uri);
            boolean image = type != null && type.startsWith("image/");
            // An item that carries its own text is that text; a provider's row
            // (`vnd.android.cursor.item/…`) is no file to read.
            if (image || item.getText() == null && (type == null || !type.startsWith("vnd.android.cursor."))) {
                try {
                    files.add(Picker.open(resolver, uri));
                    continue;
                } catch (Exception e) {
                    android.util.Log.w("nsh", "a pasted file could not be opened: " + e);
                    if (image) continue;
                }
            }
            CharSequence t = item.coerceToText(getContext());
            if (t != null) text.append(t);
        }
        int maxBytes = pasteMaxSize < 0 ? Integer.MAX_VALUE : pasteMaxSize;
        mounter.paste(id, text.toString(), files, maxBytes, uris.toArray(new String[0]));
    }

    private void reportFocus(boolean focused) {
        mounter.inputFocused(this, focused);
        mounter.reportState(id, Mounter.STATE_FOCUSED, focused);
        if (mounter.wants(id, focused ? Native.FOCUS : Native.BLUR)) {
            mounter.event(id, focused ? Native.FOCUS : Native.BLUR);
        }
    }

    /** Whether {@code clip} holds an item with a URI (a file, reported by {@link #pasted(android.content.ClipData)}). */
    private static boolean holdsUris(android.content.ClipData clip) {
        for (int i = 0; i < clip.getItemCount(); i++) {
            if (clip.getItemAt(i).getUri() != null) return true;
        }
        return false;
    }

    /** The text of {@code clip}'s items that have no URI. */
    private String textWithoutUris(android.content.ClipData clip) {
        StringBuilder text = new StringBuilder();
        for (int i = 0; i < clip.getItemCount(); i++) {
            android.content.ClipData.Item item = clip.getItemAt(i);
            if (item.getUri() != null) continue;
            CharSequence t = item.coerceToText(getContext());
            if (t != null) text.append(t);
        }
        return text.toString();
    }

    /**
     * {@code type} on the field. A number type gets {@link NumberKeys} rather than TextView's own listener, which
     * drops a decimal comma (#6271).
     */
    private void setInputType(int type) {
        edit.setInputType(type);
        if ((type & InputType.TYPE_MASK_CLASS) == InputType.TYPE_CLASS_NUMBER) {
            edit.setKeyListener(new NumberKeys(type, edit.getTextLocale()));
        }
    }

    void configure(float fontSizeDp, int weight, boolean italic, int color, String family, float letterSpacingDp,
                   int align, String placeholder, boolean hasPlaceholderColor, int placeholderColor,
                   boolean secure, int keyboard, int returnKey, int capitalize, boolean autoCorrect,
                   boolean multiline, int maxLength, boolean editable, boolean autoFocus, boolean selectOnFocus,
                   boolean hasSelectionColor, int selectionColor, boolean hasCaretColor, int caretColor,
                   int submit, boolean rtl, String fontFeatures, String fontAxes) {
        boolean wasEditable = this.editable, wasMultiline = this.multiline;
        boolean restart = ((this.submit != submit && multiline) || (!wasEditable && editable)) && configured;
        this.multiline = multiline;
        this.editable = editable;
        this.submit = submit;
        edit.setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizeDp * mounter.density);
        edit.setTextColor(color);
        edit.setLetterSpacing(TextLayouts.letterSpacing(letterSpacingDp, fontSizeDp));
        int horizontal = TextLayouts.horizontalGravity(align, rtl);
        edit.setGravity(horizontal | (multiline ? Gravity.TOP : Gravity.CENTER_VERTICAL));
        edit.setHint(placeholder);
        if (hasPlaceholderColor) edit.setHintTextColor(placeholderColor);
        else if (defaultHintColors != null) edit.setHintTextColor(defaultHintColors);
        int type;
        switch (keyboard) {
            case 1: type = InputType.TYPE_CLASS_NUMBER; break;
            case 2: type = InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_DECIMAL; break;
            // `numeric` (as React Native) and `numbers-and-punctuation`: a sign too.
            case 6:
            case 7:
                type = InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_SIGNED
                        | InputType.TYPE_NUMBER_FLAG_DECIMAL;
                break;
            case 3: type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS; break;
            case 4: type = InputType.TYPE_CLASS_PHONE; break;
            case 5: type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI; break;
            case 8: type = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD; break;
            default: type = InputType.TYPE_CLASS_TEXT;
        }
        if ((type & InputType.TYPE_MASK_CLASS) == InputType.TYPE_CLASS_TEXT) {
            // A visible password is typed as it is: never capitalized,
            // suggested or corrected.
            switch (keyboard == 8 ? 0 : capitalize) {
                case 1: type |= InputType.TYPE_TEXT_FLAG_CAP_SENTENCES; break;
                case 2: type |= InputType.TYPE_TEXT_FLAG_CAP_WORDS; break;
                case 3: type |= InputType.TYPE_TEXT_FLAG_CAP_CHARACTERS; break;
                default: break;
            }
            type |= autoCorrect && keyboard != 8
                    ? InputType.TYPE_TEXT_FLAG_AUTO_CORRECT : InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            if (multiline) type |= InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            if (secure) type = (type & ~InputType.TYPE_MASK_VARIATION) | InputType.TYPE_TEXT_VARIATION_PASSWORD;
        } else if (secure && (type & InputType.TYPE_MASK_CLASS) == InputType.TYPE_CLASS_NUMBER) {
            type |= InputType.TYPE_NUMBER_VARIATION_PASSWORD;
        }
        int selectionStart = edit.getSelectionStart(), selectionEnd = edit.getSelectionEnd();
        // Only as they change: each of these restarts the input method, which ends the word it is composing (the
        // pinyin typed so far stays as letters). A field that turns red as its text changes keeps the composition.
        boolean retyped = !configured || type != inputType || multiline != wasMultiline || editable != wasEditable;
        inputType = type;
        if (retyped) {
            // Before the input type: setSingleLine replaces a password's
            // transformation (the text would show).
            edit.setSingleLine(!multiline);
            if (multiline) edit.setMaxLines(Integer.MAX_VALUE);
            setInputType(type);
        }
        // After the input type: password types reset the typeface to monospace.
        setTypeface(family, weight, italic, fontAxes);
        edit.setFontFeatureSettings(fontFeatures);
        edit.setFontVariationSettings(TextLayouts.paintAxes(weight, fontAxes));
        // The whole selection, not only its end: an update while the text is
        // selected (`selectTextOnFocus`, then a prop set from `onFocus`) keeps it.
        if (selectionStart >= 0 && selectionEnd >= 0 && Math.max(selectionStart, selectionEnd) <= edit.length()) {
            edit.setSelection(selectionStart, selectionEnd);
        }
        int ime;
        switch (returnKey) {
            case 1: ime = EditorInfo.IME_ACTION_DONE; break;
            case 2: ime = EditorInfo.IME_ACTION_GO; break;
            case 3: ime = EditorInfo.IME_ACTION_NEXT; break;
            case 4: ime = EditorInfo.IME_ACTION_SEARCH; break;
            case 5: ime = EditorInfo.IME_ACTION_SEND; break;
            default: ime = multiline && submit == NEWLINE ? EditorInfo.IME_ACTION_NONE : EditorInfo.IME_ACTION_DONE;
        }
        restart |= configured && ime != edit.getImeOptions();
        edit.setImeOptions(ime);
        edit.setFilters(maxLength >= 0 ? new InputFilter[] {new CharLengthFilter(maxLength)} : new InputFilter[0]);
        // `readonly` keeps focus and selection, as the docs say: the text selects as a selectable TextView's does (a
        // long press on a word, the handles, Copy) while no key listener edits it and no keyboard comes up. Disabling
        // the EditText instead, as before, took the selection away too.
        // The input type set above brings back a key listener.
        if (!editable && retyped) edit.setKeyListener(null);
        if (editable == edit.isTextSelectable()) {
            // Either way TextView sets the text again, which puts the caret at 0: the selection stays where it was
            // (an editor's hidden input keeps the caret its editor has), and the move there and back is not one to
            // report.
            int a = edit.getSelectionStart(), b = edit.getSelectionEnd();
            // Making the field editable, TextView takes the focus away: `setTextIsSelectable(false)` makes the view
            // not focusable in touch mode, nor clickable or long-clickable, before anything below makes it editable
            // again. A focused field keeps the focus, as on the desktop: the next key types into it rather
            // than reaching the window, and a tap brings up the keyboard, as for any focused field it is hidden for.
            boolean focused = editable && edit.hasFocus();
            applying = true;
            refocusing = focused;
            try {
                if (!editable) {
                    edit.setTextIsSelectable(true);
                } else {
                    edit.setTextIsSelectable(false);
                    setInputType(type);
                    // As above: a password type set again resets the typeface.
                    setTypeface(family, weight, italic, fontAxes);
                    edit.setMovementMethod(ArrowKeyMovementMethod.getInstance());
                    edit.setFocusableInTouchMode(true);
                    edit.setClickable(true);
                    edit.setLongClickable(true);
                    if (focused && !edit.hasFocus()) edit.requestFocus();
                }
                if (a >= 0 && b >= 0 && Math.max(a, b) <= edit.length()) edit.setSelection(a, b);
            } finally {
                applying = false;
                refocusing = false;
            }
            // The focus did not come back: the app hears the blur it would have.
            if (focused && !edit.hasFocus() && !mounter.moving) reportFocus(false);
        }
        // A focused field that turns read-only keeps its focus and selection, but its keyboard goes away.
        if (!editable && edit.hasFocus()) hideKeyboard();
        edit.setShowSoftInputOnFocus(editable);
        if (hasCaretColor && Build.VERSION.SDK_INT >= 29) {
            edit.setTextCursorDrawable(new ColorDrawable(caretColor) {
                @Override
                public int getIntrinsicWidth() {
                    return Math.round(2 * mounter.density);
                }
            });
        }
        // TextView's own `selectAllOnFocus`: any focus (a tap, a key, `requestFocus`) selects the text; a tap that
        // focuses keeps that selection rather than placing the caret, and one on the focused field places it.
        this.selectOnFocus = selectOnFocus;
        edit.setSelectAllOnFocus(selectOnFocus);
        edit.setHighlightColor(hasSelectionColor ? TextBox.highlightColor(selectionColor) : 0x5533b5e5);
        tintHandles(hasSelectionColor ? selectionColor : null);
        boolean first = !configured;
        configured = true;
        if (first && autoFocus) post(this::focus);
        // The keyboard reads the action key when the input connects.
        if (restart && editable && edit.hasFocus()) {
            InputMethodManager imm = (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm != null) imm.restartInput(edit);
        }
    }

    /** The color the selection handles are tinted (null: the theme's). */
    private Integer handleColor;

    /**
     * Tints the selection and insertion handles {@code color}, as the
     * selection's highlight (null: the theme's, as a fresh copy of the
     * theme's drawables keeps it). Android 10 (API 29) and later.
     */
    private void tintHandles(Integer color) {
        if (Build.VERSION.SDK_INT < 29 || java.util.Objects.equals(handleColor, color)) return;
        int[] attrs = {
            android.R.attr.textSelectHandleLeft, android.R.attr.textSelectHandleRight, android.R.attr.textSelectHandle
        };
        for (int i = 0; i < attrs.length; i++) {
            android.content.res.TypedArray a = getContext().obtainStyledAttributes(new int[] {attrs[i]});
            android.graphics.drawable.Drawable d = a.getDrawable(0);
            a.recycle();
            // A handle the theme has no drawable for keeps the EditText's own;
            // the others still take the color.
            if (d == null) continue;
            d = d.mutate();
            if (color != null) d.setTint(SelectionColors.handle(color));
            if (i == 0) edit.setTextSelectHandleLeft(d);
            else if (i == 1) edit.setTextSelectHandleRight(d);
            else edit.setTextSelectHandle(d);
        }
        // Recorded only once applied, so the same color asked again is not
        // skipped as already set.
        handleColor = color;
    }

    /** Return submitted: `onSubmitEditing`, then unfocuses for `blurAndSubmit`. */
    private void submit() {
        // Submitting ends the composition: what was composed stays and is
        // sent, and a value JS sets in reply (clearing the box after a send)
        // applies at once rather than waiting for an end the keyboard may
        // never report (a dictation panel, or return committed as "\n").
        Editable text = edit.getText();
        if (text != null) BaseInputConnection.removeComposingSpans(text);
        syncComposition();
        mounter.event(id, Native.SUBMIT_EDITING, edit.getText().toString(), count, 0, 0);
        if (submit == SUBMIT_AND_BLUR) blur();
    }

    /** The caret as last reported (`onCaretMove`): x, y, width, height in dp. */
    private final float[] caret = new float[4];

    /**
     * `onCaretMove` while the input edits, if its caret moved: the caret at the
     * selection's end, in the input's coordinates (dp; the EditText's padding,
     * gravity and scrolling applied).
     */
    private void reportCaret(android.widget.TextView view) {
        if (mounter == null || !mounter.wants(id, Native.CARET_MOVE) || !view.hasFocus()) return;
        android.text.Layout layout = view.getLayout();
        int end = view.getSelectionEnd();
        if (layout == null || end < 0) return;
        int line = layout.getLineForOffset(end);
        float d = mounter.density;
        // The EditText sits in the container's padding (the content box).
        float left = view.getLeft() + view.getTotalPaddingLeft() - view.getScrollX();
        float top = view.getTop() + view.getTotalPaddingTop() - view.getScrollY();
        float[] now = {
            (left + layout.getPrimaryHorizontal(end)) / d,
            (top + layout.getLineTop(line)) / d,
            // The cursor drawable is 2dp wide (`caretColor`'s too).
            2,
            (layout.getLineBottom(line) - layout.getLineTop(line)) / d,
        };
        if (java.util.Arrays.equals(now, caret)) return;
        System.arraycopy(now, 0, caret, 0, 4);
        mounter.eventMap(id, Native.CARET_MOVE, new String[] {"boundsX", "boundsY", "boundsWidth", "boundsHeight"},
                new Object[] {(double) now[0], (double) now[1], (double) now[2], (double) now[3]});
    }

    /** `onKeyPress`. */
    private void key(String key) {
        if (mounter.wants(id, Native.KEY_PRESS)) {
            mounter.eventMap(id, Native.KEY_PRESS, new String[] {"key"}, new Object[] {key});
        }
    }

    /**
     * Reports a change of the composition (`onCompositionChange`) and applies
     * the value JS set during it once it ends. Read from the composing span
     * after every edit rather than from the connection's calls: keyboards
     * start, change and end compositions in many ways (`setComposingText`,
     * `setComposingRegion`, commits, batch edits, focus changes).
     */
    private void syncComposition() {
        Editable text = edit.getText();
        int start = text == null ? -1 : BaseInputConnection.getComposingSpanStart(text);
        int end = text == null ? -1 : BaseInputConnection.getComposingSpanEnd(text);
        boolean now = start >= 0 && end >= 0 && start != end;
        String composedNow = now ? text.subSequence(Math.min(start, end), Math.max(start, end)).toString() : "";
        if (now == inComposition && composedNow.equals(composed)) return;
        inComposition = now;
        composed = composedNow;
        if (mounter.wants(id, Native.COMPOSITION_CHANGE)) {
            mounter.eventMap(id, Native.COMPOSITION_CHANGE, new String[] {"composing", "text"},
                    new Object[] {now, composedNow});
        }
        if (!now && pendingText != null) {
            // Not from inside the text watcher: the edit that ended the
            // composition is still in progress there.
            if (watching) post(this::applyPending);
            else applyPending();
        }
    }

    /** The value JS set during the composition, unless the user typed since (or composes again). */
    private void applyPending() {
        if (inComposition || pendingText == null) return;
        String text = pendingText;
        pendingText = null;
        setValue(text, pendingCount);
    }

    /**
     * `maxLength`: the user's edits keep the text within {@code max} characters, counted as Unicode code points (an
     * emoji is one, though a Java string holds two chars for it), as on every platform; `LengthFilter` counts chars.
     * An insertion longer than the room left goes in cut between user-perceived characters, never inside one (a
     * letter with its accent, an emoji with its skin tone), as the core's `clip_chars` cuts. The app's value is
     * never cut, as nowhere else.
     */
    private final class CharLengthFilter implements InputFilter {
        private final int max;

        CharLengthFilter(int max) {
            this.max = max;
        }

        @Override
        public CharSequence filter(CharSequence source, int start, int end, Spanned dest, int dstart, int dend) {
            if (applying) return null;
            int kept = Character.codePointCount(dest, 0, dstart)
                    + Character.codePointCount(dest, dend, dest.length());
            int room = max - kept;
            if (Character.codePointCount(source, start, end) <= room) return null;
            if (room <= 0) return "";
            BreakIterator graphemes = BreakIterator.getCharacterInstance();
            String text = source.subSequence(start, end).toString();
            graphemes.setText(text);
            int cut = 0;
            int used = 0;
            for (int next = graphemes.next(); next != BreakIterator.DONE; next = graphemes.next()) {
                used += text.codePointCount(cut, next);
                if (used > room) break;
                cut = next;
            }
            return source.subSequence(start, start + cut);
        }
    }

    /**
     * Reports the keys of soft keyboards, which edit through the input
     * connection rather than with key events.
     */
    private final class KeyConnection extends InputConnectionWrapper {
        /** The text being composed (a word the keyboard may still change). */
        private CharSequence composing;

        KeyConnection(InputConnection target) {
            super(target, true);
        }

        @Override
        public boolean setComposingText(CharSequence text, int position) {
            int before = composing == null ? 0 : composing.length();
            if (text.length() > before) key(text.subSequence(text.length() - 1, text.length()).toString());
            else if (text.length() < before) key("Backspace");
            composing = text;
            boolean done = super.setComposingText(text, position);
            syncComposition();
            return done;
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            boolean done = super.setComposingRegion(start, end);
            syncComposition();
            return done;
        }

        @Override
        public boolean finishComposingText() {
            composing = null;
            boolean done = super.finishComposingText();
            syncComposition();
            return done;
        }

        @Override
        public boolean commitText(CharSequence text, int position) {
            String added = text.toString();
            // Committing the word being composed adds only what is new.
            if (composing != null && added.startsWith(composing.toString())) added = added.substring(composing.length());
            composing = null;
            if (added.equals("\n")) key("Enter");
            else if (!added.isEmpty()) key(added);
            // Keyboards that type return as a line break rather than as the
            // action key: an input that submits takes no line break.
            if (multiline && submit != NEWLINE && text.toString().equals("\n")) {
                submit();
                return true;
            }
            boolean done = super.commitText(text, position);
            syncComposition();
            return done;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            deleted(before, after);
            boolean done = super.deleteSurroundingText(before, after);
            syncComposition();
            return done;
        }

        /**
         * Keyboards that delete by code points (Hex, FlorisBoard) call this
         * rather than {@link #deleteSurroundingText}: over an empty field
         * (an editor's sink) it changes nothing and still returns true, so
         * the keyboard sends no KEYCODE_DEL either; the key is all there is.
         */
        @Override
        public boolean deleteSurroundingTextInCodePoints(int before, int after) {
            deleted(before, after);
            boolean done = super.deleteSurroundingTextInCodePoints(before, after);
            syncComposition();
            return done;
        }

        /** A deletion around the caret, as the key it stands for: back over text before it, else forward. */
        private void deleted(int before, int after) {
            if (before > 0) key("Backspace");
            else if (after > 0) key("Delete");
        }

        @Override
        public boolean endBatchEdit() {
            boolean more = super.endBatchEdit();
            syncComposition();
            return more;
        }

        @Override
        public void closeConnection() {
            super.closeConnection();
            syncComposition();
        }
    }

    /** The edit menu a component drawing its own selection opened (`Command::OpenEditMenu`), while it is open. */
    private android.view.ActionMode editMenu;
    /** What it points at, in the root view (dp), and the actions' bits (cut 1, copy 2, paste 4, select all 8). */
    private float menuX, menuY, menuWidth, menuHeight;
    private int menuActions;

    /**
     * Opens the system's floating text toolbar over {@code x, y, width, height} in the root view, offering
     * {@code actions}: Cut, Copy and Select all are reported (`onEditAction`), Paste is the field's own paste.
     */
    void openEditMenu(float x, float y, float width, float height, int actions) {
        menuX = x;
        menuY = y;
        menuWidth = width;
        menuHeight = height;
        menuActions = actions;
        if (editMenu != null) {
            editMenu.invalidate();
            editMenu.invalidateContentRect();
            return;
        }
        // From the root view: a floating toolbar keeps to the view that started it, and the field is a sliver at
        // the caret, so its toolbar would sit there over the selection's handles whatever the bounds said.
        View origin = edit.getRootView() == mounter.host.getRootView() ? mounter.host : edit.getRootView();
        editMenu = origin.startActionMode(new android.view.ActionMode.Callback2() {
            @Override
            public boolean onCreateActionMode(android.view.ActionMode m, android.view.Menu menu) {
                menu.add(android.view.Menu.NONE, android.R.id.cut, 0, android.R.string.cut);
                menu.add(android.view.Menu.NONE, android.R.id.copy, 1, android.R.string.copy);
                menu.add(android.view.Menu.NONE, android.R.id.paste, 2, android.R.string.paste);
                menu.add(android.view.Menu.NONE, android.R.id.selectAll, 3, android.R.string.selectAll);
                return true;
            }

            @Override
            public boolean onPrepareActionMode(android.view.ActionMode m, android.view.Menu menu) {
                android.content.ClipboardManager board = (android.content.ClipboardManager)
                        getContext().getSystemService(Context.CLIPBOARD_SERVICE);
                boolean pastes = board != null && board.hasPrimaryClip();
                menu.findItem(android.R.id.cut).setVisible((menuActions & 1) != 0);
                menu.findItem(android.R.id.copy).setVisible((menuActions & 2) != 0);
                menu.findItem(android.R.id.paste).setVisible((menuActions & 4) != 0 && pastes);
                menu.findItem(android.R.id.selectAll).setVisible((menuActions & 8) != 0);
                return true;
            }

            @Override
            public boolean onActionItemClicked(android.view.ActionMode m, android.view.MenuItem item) {
                int itemId = item.getItemId();
                String action = itemId == android.R.id.cut ? "cut"
                        : itemId == android.R.id.copy ? "copy"
                        : itemId == android.R.id.selectAll ? "selectAll" : null;
                if (action != null) {
                    mounter.event(id, Native.EDIT_ACTION, action, 0, 0, 0);
                } else if (itemId == android.R.id.paste) {
                    edit.onTextContextMenuItem(android.R.id.paste);
                } else {
                    return false;
                }
                m.finish();
                return true;
            }

            @Override
            public void onDestroyActionMode(android.view.ActionMode m) {
                if (editMenu == m) editMenu = null;
            }

            @Override
            public void onGetContentRect(android.view.ActionMode m, View v, android.graphics.Rect out) {
                // From the root view (the surface, or the window of the modal the field is in) to the view that started it.
                View root = v.getRootView() == mounter.host.getRootView() ? mounter.host : v.getRootView();
                int[] rootAt = new int[2], at = new int[2];
                root.getLocationOnScreen(rootAt);
                v.getLocationOnScreen(at);
                float d = mounter.density;
                int left = Math.round(menuX * d) + rootAt[0] - at[0];
                int top = Math.round(menuY * d) + rootAt[1] - at[1];
                out.set(left, top, left + Math.round(menuWidth * d), top + Math.round(menuHeight * d));
            }
        }, android.view.ActionMode.TYPE_FLOATING);
    }

    /** Closes the menu {@link #openEditMenu} opened. */
    void closeEditMenu() {
        android.view.ActionMode m = editMenu;
        editMenu = null;
        if (m != null) m.finish();
    }

    /** Ends the EditText's own toolbar, if it is open. */
    private void finishTextActions() {
        android.view.ActionMode m = textActions;
        textActions = null;
        if (m != null) m.finish();
    }

    /**
     * `insertText`: {@code text} in place of the selection, as the user's edit. The change goes through the
     * EditText's filters, so `maxLength` clips it and TextView's undo history records it as a step of its own (an
     * edit from outside the keyboard is never merged into the typing before it); the text watcher reports it
     * (`onChangeText`) and no key is reported. A composition in progress is committed first, as the text the
     * keyboard composed stays. A single-line input gets the line breaks as spaces, as a paste does there.
     */
    void insertText(String text) {
        if (!editable) {
            android.util.Log.w("nsh", "insertText: the input is read-only");
            return;
        }
        Editable content = edit.getText();
        if (content == null) return;
        commitComposition();
        text = text.replace("\r\n", "\n").replace('\r', '\n');
        if (!multiline) {
            int end = text.length();
            while (end > 0 && text.charAt(end - 1) == '\n') end--;
            text = text.substring(0, end).replace('\n', ' ');
        }
        int a = Math.max(0, edit.getSelectionStart()), b = Math.max(0, edit.getSelectionEnd());
        int start = Math.min(a, b), end = Math.max(a, b), before = content.length();
        content.replace(start, end, text);
        // The caret after what went in (as much as `maxLength` let in), as a paste leaves it: replacing a selection
        // that starts at the replaced range would otherwise leave the new text selected, and the next insert would
        // replace it.
        int caret = Math.max(start, Math.min(content.length(), end + content.length() - before));
        edit.setSelection(caret);
        // An edit ends the EditText's toolbar, as its own paste does.
        finishTextActions();
    }

    /**
     * `commitComposition` (and before `insertText`): the keyboard's composition ends, the text it composed staying
     * as committed text; the end applies the value JS set during it ({@link #syncComposition}).
     */
    void commitComposition() {
        Editable content = edit.getText();
        if (content == null || BaseInputConnection.getComposingSpanStart(content) < 0) return;
        BaseInputConnection.removeComposingSpans(content);
        syncComposition();
        // The keyboard drops the word it was composing rather than editing it on.
        InputMethodManager imm = (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
        if (imm != null) imm.restartInput(edit);
    }

    /** Selects {@code start..end} (clamped to the text). */
    void select(int start, int end) {
        int length = edit.length();
        edit.setSelection(Math.min(start, length), Math.min(Math.max(start, end), length));
    }

    /**
     * Puts the caret where a tap at ({@code x}, {@code y}) in this view would (`Command::SetSelectionAt`, after the
     * focus a press passed on to the input gave it): nothing while it is not focused, nor when that focus selected
     * the whole text (`selectTextOnFocus`), as a tap's keeps that.
     */
    void placeCaret(float x, float y) {
        if (!edit.hasFocus()) return;
        int length = edit.length();
        if (selectOnFocus && length > 0 && edit.getSelectionStart() == 0 && edit.getSelectionEnd() == length) return;
        int offset = edit.getOffsetForPosition(x - edit.getLeft(), y - edit.getTop());
        if (offset >= 0) edit.setSelection(Math.min(offset, length));
    }

    /**
     * Sets the font, after what resets it. As a `TextView` it is given the plain typeface and makes it heavier itself
     * for the user's bold text, by thickening the glyphs of a registered font: its paint takes the family's own heavier
     * face, which the engine measured the field with.
     */
    private void setTypeface(String family, int weight, boolean italic, String fontAxes) {
        edit.setTypeface(TextLayouts.plainTypeface(family, weight, italic, fontAxes));
        if (TextLayouts.weightAdjustment != 0) {
            edit.getPaint().setTypeface(TextLayouts.typeface(family, weight, italic, fontAxes));
        }
    }

    /** Autofill: a hint ("" for none, null for the default). */
    void setAutofill(String hint) {
        if (Build.VERSION.SDK_INT < 26) return;
        if (hint == null) {
            edit.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_AUTO);
            edit.setAutofillHints((String[]) null);
        } else if (hint.isEmpty()) {
            edit.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        } else {
            edit.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_YES);
            edit.setAutofillHints(hint);
        }
    }

    /**
     * Sets the text from JS unless the user typed since JS saw `count`. During
     * a composition the newest value waits for its end (see
     * {@link #syncComposition}), where `count` is checked again. True when it
     * is dropped as stale now: a selection JS set with it is stale too.
     */
    boolean setValue(String text, int count) {
        if (inComposition) {
            pendingText = text;
            pendingCount = count;
            return false;
        }
        // A newer value replaces one still waiting for the composition's end.
        pendingText = null;
        if (count != this.count) return true;
        if (text.contentEquals(edit.getText())) return false;
        applying = true;
        known = text;
        int start = edit.getSelectionStart(), selection = edit.getSelectionEnd();
        // A caret at the end stays at the end, as UIKit's and the web's do:
        // a value that grows (an editor's hidden input holding the text
        // before its caret) keeps the caret after it, where an input method
        // reads the text it moves through.
        boolean atEnd = start == selection && selection == edit.length();
        edit.setText(text);
        edit.setSelection(atEnd ? text.length() : Math.min(Math.max(selection, 0), text.length()));
        applying = false;
        // `setText` puts the caret at 0 on the way, which is not a move to
        // report: only where it ends up, when that changed.
        int newStart = edit.getSelectionStart(), newEnd = edit.getSelectionEnd();
        if ((newStart != start || newEnd != selection) && mounter != null
                && mounter.wants(id, Native.SELECTION_CHANGE)) {
            mounter.eventMap(id, Native.SELECTION_CHANGE, new String[] {"start", "end"},
                    new Object[] {(double) newStart, (double) newEnd});
        }
        return false;
    }

    /**
     * `InputConfig`'s `scrollbarVisible` (whether the text's own scroll bar
     * shows; the text scrolls either way) and `reportScroll` (a bar of the
     * app's follows the text: how far it scrolled is reported, at once and on
     * every change).
     */
    void setScrollbar(boolean visible, boolean reportScroll) {
        edit.setVerticalScrollBarEnabled(visible && defaultVerticalBar);
        this.reportsScroll = reportScroll;
        if (!reportScroll) return;
        reportedY = reportedContent = reportedWidth = reportedHeight = -1;
        // After the rest of the config (multiline, font) is applied.
        post(this::reportScroll);
    }

    /** The text's scrolled height (px), at least the viewport's. */
    private int textHeight() {
        Layout layout = edit.getLayout();
        int text = (layout == null ? 0 : layout.getHeight()) + edit.getTotalPaddingTop() + edit.getTotalPaddingBottom();
        return Math.max(text, edit.getHeight());
    }

    /** Reports how far the text scrolled when that, its height or the viewport changed. */
    private void reportScroll() {
        if (!reportsScroll || mounter == null) return;
        int y = edit.getScrollY(), content = textHeight(), width = edit.getWidth(), height = edit.getHeight();
        if (y == reportedY && content == reportedContent && width == reportedWidth && height == reportedHeight) {
            return;
        }
        reportedY = y;
        reportedContent = content;
        reportedWidth = width;
        reportedHeight = height;
        float d = mounter.density;
        mounter.inputScroll(id, y / d, width / d, content / d, width / d, height / d);
    }

    /** `Command::ScrollTo` (a built-in bar's drags): scrolls the text to {@code yDp}, within its range. */
    void scrollTextTo(float yDp) {
        if (!multiline) return;
        int max = Math.max(0, textHeight() - edit.getHeight());
        int y = Math.max(0, Math.min(Math.round(yDp * mounter.density), max));
        edit.scrollTo(edit.getScrollX(), y);
    }

    /** The content box in the input's frame (px), kept so that the padding follows the frame's size. */
    private int contentX, contentY, contentW = -1, contentH = -1;

    void setContent(int x, int y, int w, int h) {
        contentX = x; contentY = y; contentW = w; contentH = h;
        applyContent(getWidth(), getHeight());
    }

    // Padding of the container: the EditText fills the content box. A new box can arrive before the frame it
    // belongs to (an input that shrinks), so the insets come from the size being laid out, not from the old frame.
    private void applyContent(int width, int height) {
        if (contentW < 0) return;
        setPadding(contentX, contentY, Math.max(0, width - contentX - contentW), Math.max(0, height - contentY - contentH));
    }

    @Override
    protected void onMeasure(int widthSpec, int heightSpec) {
        applyContent(MeasureSpec.getSize(widthSpec), MeasureSpec.getSize(heightSpec));
        super.onMeasure(widthSpec, heightSpec);
    }

    /** Focuses the field, now or once it shows; a disabled one takes no focus. */
    void focus() {
        if (mounter.disabled(this)) return;
        if (edit.isShown() && edit.hasWindowFocus() && edit.getWidth() > 0) {
            edit.requestFocus();
            if (editable) showKeyboard();
            else hideKeyboard();
            return;
        }
        // A field focused as it mounts (`autoFocus`, or `ref.focus()` from a
        // mount effect) is not laid out yet, or its window has no focus: the
        // focus request fails, or the IME does not serve the field and drops
        // the keyboard request. Wait until it is shown in a focused window.
        if (pendingFocus != null) return;
        pendingFocus = new android.view.ViewTreeObserver.OnGlobalLayoutListener() {
            @Override
            public void onGlobalLayout() {
                if (!edit.isShown() || !edit.hasWindowFocus() || edit.getWidth() <= 0) return;
                cancelPendingFocus();
                if (mounter.disabled(InputBox.this)) return;
                edit.requestFocus();
                if (editable) {
                    // The IME serves the field once the focus change is dispatched.
                    edit.post(InputBox.this::showKeyboard);
                } else {
                    hideKeyboard();
                }
            }
        };
        getViewTreeObserver().addOnGlobalLayoutListener(pendingFocus);
        getViewTreeObserver().addOnWindowFocusChangeListener(pendingWindowFocus);
        // Whoever asked (`ref.focus()` or `autoFocus`), this is now
        // the latest request: a newer one or a blur ends the wait.
        if (mounter != null) mounter.inputFocusWaits(this);
    }

    /** {@link #focus()} waiting for the field to be shown in a focused window. */
    private android.view.ViewTreeObserver.OnGlobalLayoutListener pendingFocus;
    private final android.view.ViewTreeObserver.OnWindowFocusChangeListener pendingWindowFocus = focused -> {
        if (focused && pendingFocus != null) pendingFocus.onGlobalLayout();
    };

    /** Whether {@link #focus()} still waits for the field to be shown in a focused window. */
    boolean focusPending() {
        return pendingFocus != null;
    }

    /**
     * Ends a waiting {@link #focus()}: the field is shown (it is focused
     * next), a newer focus request or a blur took over, or it left its
     * window. The mounter forgets the request with it.
     */
    void cancelPendingFocus() {
        if (pendingFocus == null) return;
        getViewTreeObserver().removeOnGlobalLayoutListener(pendingFocus);
        getViewTreeObserver().removeOnWindowFocusChangeListener(pendingWindowFocus);
        pendingFocus = null;
        if (mounter != null) mounter.inputFocusWaitEnded(this);
    }

    @Override
    protected void onDetachedFromWindow() {
        cancelPendingFocus();
        // The edit menu is started from the root view, so it outlives the field: end it with the field.
        closeEditMenu();
        finishTextActions();
        super.onDetachedFromWindow();
    }

    /**
     * Shows the software keyboard for this field. {@code autoFocus} and
     * {@code focus()} after a dialog opens often run before the window can
     * take the IME; {@link InputMethodManager#SHOW_IMPLICIT} then returns
     * false and nothing comes up. Ask again once the view is ready, with
     * no show flags (as React Native does), so the keyboard still rises.
     */
    private void showKeyboard() {
        if (!editable) return;
        InputMethodManager imm = (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
        if (imm == null) return;
        if (imm.showSoftInput(edit, 0)) return;
        edit.post(() -> {
            if (!editable || !edit.hasFocus()) return;
            InputMethodManager again = (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
            if (again != null) again.showSoftInput(edit, 0);
        });
    }

    void blur() {
        cancelPendingFocus();
        if (!edit.hasFocus()) return;
        hideKeyboard();
        // Keep focus in this window without selecting another input, and
        // leave subsequent hardware keys on the window's dispatch path.
        mounter.releaseFocusOf(this);
    }

    private void hideKeyboard() {
        InputMethodManager imm = (InputMethodManager) getContext().getSystemService(Context.INPUT_METHOD_SERVICE);
        if (imm != null && edit.getWindowToken() != null) {
            imm.hideSoftInputFromWindow(edit.getWindowToken(), 0);
        }
    }

    @Override
    public int nodeId() {
        return id;
    }

    @Override
    public void onVisibilityAggregated(boolean isVisible) {
        super.onVisibilityAggregated(isVisible);
        mounter.keyframeVisibility(id, isVisible);
    }
}
