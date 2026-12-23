package com.longbridge.nsh;

/**
 * What a component gets from its app: the context to make its views with, and
 * a way to tell the app its events and its own size. Any thread.
 */
public final class NshComponentContext {
    private final NshView view;
    private final int id;

    NshComponentContext(NshView view, int id) {
        this.view = view;
        this.id = id;
    }

    int id() {
        return id;
    }

    /**
     * The context of the {@link NshView} the component is in (its activity's):
     * for the component's views, resources and system services. Its
     * {@code getApplicationContext()} is the one to keep in what outlives the
     * component. In NSH's own activities it is a {@code ContextWrapper} of the
     * activity, which moves to the activity Android makes again for a
     * configuration change, the app still running: the component finds the
     * {@code Activity} through {@code getBaseContext()} when it needs one, and
     * keeps none.
     *
     * @return the context
     */
    public android.content.Context getContext() {
        return view.getContext();
    }

    /**
     * Emits {@code event}: the JS handler {@code on<Event>} gets {@code data}.
     *
     * @param event the event
     * @param data JSON as Java objects (see {@link NshComponent#setProp}), or null
     */
    public void emit(String event, Object data) {
        // Serialized before the view's lock is taken: it may call the component's own code.
        view.componentEvent(id, event, data == null ? null : Json.stringify(data));
    }

    /**
     * The component's own size, used where its style leaves a dimension open.
     *
     * @param width in dp
     * @param height in dp
     */
    public void setSize(float width, float height) {
        view.componentSize(id, width, height);
    }

    /**
     * Moves NSH's keyboard focus to the Tab stop after the component, as
     * Tab from it would: a component whose own controls end hands the focus
     * back. Any thread; it moves on the UI thread.
     */
    public void focusNext() {
        view.componentFocusMove(id, true);
    }

    /**
     * Moves NSH's keyboard focus to the Tab stop before the component, as
     * Shift+Tab from it would. Any thread; it moves on the UI thread.
     */
    public void focusPrevious() {
        view.componentFocusMove(id, false);
    }
}
