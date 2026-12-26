package com.longbridge.nsh;

import android.Manifest;
import android.app.Activity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.Icon;
import android.media.AudioAttributes;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.service.notification.StatusBarNotification;
import android.util.Log;

import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.WeakHashMap;
import java.util.function.Consumer;

/**
 * {@code Notifications} of {@code nsh}: the system's notifications. They show in one channel; a press opens the app's
 * launcher activity with the notification's id in an extra, which {@link #handleIntent} reports, so
 * {@link NshView#handleNotificationIntent} must get the activity's intents (the packaged and development activities do).
 * A button opens it the same way, with the button's id in another extra.
 *
 * <p>Android has no badge count to set: launchers mark an app that has notifications showing. The app's count goes with
 * the notifications shown after it ({@code Notification.Builder.setNumber}), which launchers that show numbers read.
 *
 * <p>Android 13 asks for {@code POST_NOTIFICATIONS}, which {@code nsh package} declares for apps granted
 * {@code notifications}. An embedding app that does not declare it gets {@code denied}, without a prompt.
 */
final class Notifications {
    private static final String TAG = "nsh";
    private static final String CHANNEL = "com.longbridge.nsh.notifications";
    /** What the channels of the app's own sounds start with, the sound's name after it. */
    private static final String SOUND_CHANNEL = CHANNEL + ".sound.";
    private static final String EXTRA = "com.longbridge.nsh.NOTIFICATION";
    /** With {@link #EXTRA}, the id of the button pressed. */
    private static final String ACTION_EXTRA = "com.longbridge.nsh.NOTIFICATION_ACTION";
    private static final String PREFERENCES = "com.longbridge.nsh.notifications";
    private static final String ASKED = "asked";
    /** The id of every notification, the app's id being its tag. */
    private static final int NOTIFICATION_ID = 1;
    /** The group of silent notifications, which has no summary to alert. */
    private static final String SILENT_GROUP = "com.longbridge.nsh.silent";

    /** The mounter that listens to presses, once the app does. UI thread. */
    private static Mounter listener;
    /** Presses before the app listens: the notification's id and the button's, null for none. UI thread. */
    private static final List<String[]> presses = new ArrayList<>();
    /** The count {@code setBadge} set. UI thread. */
    private static int badge;
    /** The permission requests waiting for the prompt showing: their mounters and ids. UI thread. */
    private static final List<Object[]> waiting = new ArrayList<>();
    /**
     * The request that shows each notification waiting for its icon, by its id: one shown again or closed since is not
     * shown once its icon arrives. UI thread.
     */
    private static final Map<String, Object> iconWaits = new HashMap<>();
    /** The intents {@link #foreign} looked at, by identity, for as long as their activities keep them. UI thread. */
    private static final Set<Intent> foreignHandled = Collections.newSetFromMap(new WeakHashMap<>());

    private Notifications() {}

    /** A command, as {@code encode.rs} wrote it. UI thread. */
    static void command(Mounter mounter, ByteBuffer b, Object[] objects) {
        Context context = mounter.context;
        switch (b.getInt()) {
            case 0: {
                int request = b.getInt();
                boolean ask = b.getInt() != 0;
                if (ask && permission(context).equals("default")) {
                    Activity activity = SystemUi.activity(context);
                    if (activity != null) {
                        ask(activity, mounter, request);
                        return;
                    }
                }
                answerPermission(mounter, request);
                return;
            }
            case 1: {
                int request = b.getInt();
                String id = (String) objects[b.getInt()];
                String title = (String) objects[b.getInt()];
                String body = (String) objects[b.getInt()];
                boolean silent = b.getInt() != 0;
                String sound = (String) objects[b.getInt()];
                String[][] actions = new String[b.getInt()][];
                for (int i = 0; i < actions.length; i++) {
                    actions[i] = new String[] {(String) objects[b.getInt()], (String) objects[b.getInt()]};
                }
                String icon = (String) objects[b.getInt()];
                boolean pixels = b.getInt() != 0;
                if (icon.isEmpty()) {
                    iconWaits.remove(id);
                    answerShown(mounter, request, show(context, id, title, body, silent, sound, actions, null));
                    return;
                }
                Object wait = new Object();
                iconWaits.put(id, wait);
                loadIcon(mounter, icon, pixels, bitmap -> {
                    // Shown again or closed since: it counts as shown and replaced.
                    boolean shown = !iconWaits.remove(id, wait)
                            || show(context, id, title, body, silent, sound, actions, bitmap);
                    answerShown(mounter, request, shown);
                });
                return;
            }
            case 2: {
                String id = (String) objects[b.getInt()];
                iconWaits.remove(id);
                manager(context).cancel(id, NOTIFICATION_ID);
                return;
            }
            case 3: {
                listener = mounter;
                List<String[]> waiting = new ArrayList<>(presses);
                presses.clear();
                for (String[] press : waiting) pressed(press[0], press[1]);
                return;
            }
            case 4: {
                badge = b.getInt();
                return;
            }
            case 5: {
                iconWaits.clear();
                // NSH's own, those an earlier run left included; an embedding app's notifications stay.
                NotificationManager manager = manager(context);
                for (StatusBarNotification n : manager.getActiveNotifications()) {
                    String channel = n.getNotification().getChannelId();
                    if (n.getId() == NOTIFICATION_ID && n.getTag() != null && channel != null
                            && (channel.equals(CHANNEL) || channel.startsWith(SOUND_CHANNEL))) {
                        manager.cancel(n.getTag(), NOTIFICATION_ID);
                    }
                }
                return;
            }
            default:
        }
    }

    /** The mounter went: nothing is reported to it any more. UI thread. */
    static void forget(Mounter mounter) {
        if (listener == mounter) listener = null;
    }

    /**
     * Reports the press an activity's {@code intent} carries, if any: one of NSH's notifications to the app, one that
     * other code showed (an intent {@link ForeignIntents#isPress} takes for one) to the handler Rust code set
     * ({@code notifications.rs}). UI thread.
     */
    static void handleIntent(Context context, Intent intent) {
        if (intent == null) return;
        String id = intent.getStringExtra(EXTRA);
        if (id == null) {
            foreign(intent);
            return;
        }
        // Recents opens a finished app again with the intent its task started with, which was reported then.
        if ((intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return;
        // Once: an activity recreated with the same intent has not been pressed again.
        intent.removeExtra(EXTRA);
        String action = intent.getStringExtra(ACTION_EXTRA);
        intent.removeExtra(ACTION_EXTRA);
        // The system removes a notification that was pressed itself (`setAutoCancel`), not one whose button was.
        if (action != null) manager(context).cancel(id, NOTIFICATION_ID);
        pressed(id, action);
    }

    /**
     * Hands {@code intent} to the handler of the notifications NSH did not show if it may be a press of one, once:
     * an activity recreated with the same intent object has not been pressed again. Its extras stay as they are for
     * the app's other code, such as the SDK that showed the notification. UI thread.
     */
    private static void foreign(Intent intent) {
        if (!foreignHandled.add(intent)) return;
        Bundle extras;
        Set<String> keys;
        try {
            extras = intent.getExtras();
            keys = extras == null ? null : extras.keySet();
        } catch (RuntimeException e) {
            // A value of a class this process cannot load fails the whole bundle on older Android versions.
            Log.w(TAG, "cannot read the extras of the activity's intent", e);
            return;
        }
        if (!ForeignIntents.isPress(intent.getAction(), intent.getFlags(), keys)) return;
        String action = intent.getAction();
        String data = intent.getDataString();
        nativeForeignPressed(ForeignIntents.json(plain(extras)), action == null ? "" : action, data == null ? "" : data);
    }

    /**
     * {@code extras} as plain Java values for {@link ForeignIntents#json}, without NSH's own: bundles as maps,
     * parcelable arrays and lists as lists. A value that cannot be read is {@code null}.
     */
    @SuppressWarnings("deprecation")
    private static Map<String, Object> plain(Bundle extras) {
        Map<String, Object> map = new LinkedHashMap<>();
        for (String key : extras.keySet()) {
            if (key == null || ForeignIntents.own(key)) continue;
            Object value;
            try {
                value = extras.get(key);
            } catch (RuntimeException e) {
                Log.w(TAG, "cannot read the extra " + key + " of the activity's intent", e);
                value = null;
            }
            map.put(key, plainValue(value));
        }
        return map;
    }

    private static Object plainValue(Object value) {
        if (value instanceof Bundle) return plain((Bundle) value);
        if (value instanceof Object[]) {
            List<Object> list = new ArrayList<>();
            for (Object item : (Object[]) value) list.add(plainValue(item));
            return list;
        }
        if (value instanceof List) {
            List<Object> list = new ArrayList<>();
            for (Object item : (List<?>) value) list.add(plainValue(item));
            return list;
        }
        return value;
    }

    /** The extras ({@code extras}, JSON), action and data URI ({@code ""} for none) of a press. UI thread. */
    private static native void nativeForeignPressed(String extras, String action, String data);

    /** Reports a press of the notification {@code id}, or of its button {@code action}. */
    private static void pressed(String id, String action) {
        if (listener == null) {
            presses.add(new String[] {id, action});
            return;
        }
        String[] keys = action == null ? new String[] {"pressed"} : new String[] {"pressed", "action"};
        Object[] values = action == null ? new Object[] {id} : new Object[] {id, action};
        listener.eventMap(1, Native.NOTIFICATION, keys, values);
    }

    private static void answerPermission(Mounter mounter, int request) {
        mounter.eventMap(1, Native.NOTIFICATION, new String[] {"id", "permission"},
                new Object[] {(double) request, permission(mounter.context)});
    }

    private static void answerShown(Mounter mounter, int request, boolean shown) {
        mounter.eventMap(1, Native.NOTIFICATION, new String[] {"id", "shown"}, new Object[] {(double) request, shown});
    }

    /**
     * Loads the image {@code uri} at the size of a large icon for {@code done}, which gets null when it does not load
     * and may run before this returns. UI thread.
     */
    private static void loadIcon(Mounter mounter, String uri, boolean pixels, Consumer<Bitmap> done) {
        int side = mounter.context.getResources().getDimensionPixelSize(android.R.dimen.notification_large_icon_width);
        Images.Image cached = mounter.images.request(uri, side, 0, 0, 0, pixels, (image, error) -> {
            if (image == null) Log.w(TAG, "a notification shows without its icon " + uri + ": " + error);
            done.accept(image == null ? null : bitmap(image, side));
        });
        if (cached != null) done.accept(bitmap(cached, side));
    }

    /**
     * {@code image} as a bitmap at most {@code side} pixels long, an animation's first frame: the system takes a copy
     * of its pixels through a transaction of limited size.
     */
    private static Bitmap bitmap(Images.Image image, int side) {
        boolean still = image.content instanceof Bitmap;
        Bitmap bitmap = still ? (Bitmap) image.content : null;
        Drawable drawable = still ? null : (Drawable) image.content;
        int width = still ? bitmap.getWidth() : drawable.getIntrinsicWidth();
        int height = still ? bitmap.getHeight() : drawable.getIntrinsicHeight();
        float scale = Math.min(1, side / (float) Math.max(1, Math.max(width, height)));
        if (still && scale == 1) return bitmap;
        int w = Math.max(1, Math.round(width * scale)), h = Math.max(1, Math.round(height * scale));
        if (still) return Bitmap.createScaledBitmap(bitmap, w, h, true);
        Bitmap frame = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
        drawable.setBounds(0, 0, w, h);
        drawable.draw(new Canvas(frame));
        return frame;
    }

    private static NotificationManager manager(Context context) {
        return (NotificationManager) context.getSystemService(Context.NOTIFICATION_SERVICE);
    }

    /** {@code NotificationPermission}'s name: `default` until the user was asked on Android 13. */
    private static String permission(Context context) {
        if (Build.VERSION.SDK_INT >= 33
                && context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            boolean asked = preferences(context).getBoolean(ASKED, false);
            return asked || !Permissions.declared(context, Manifest.permission.POST_NOTIFICATIONS) ? "denied" : "default";
        }
        return manager(context).areNotificationsEnabled() ? "granted" : "denied";
    }

    private static SharedPreferences preferences(Context context) {
        return context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE);
    }

    @SuppressWarnings("deprecation")
    private static boolean show(Context context, String id, String title, String body, boolean silent, String sound,
            String[][] actions, Bitmap largeIcon) {
        if (!permission(context).equals("granted")) return false;
        NotificationManager manager = manager(context);
        // The app's sound, a raw resource `nsh package` added; none found plays the default.
        Uri soundUri = null;
        if (!silent && !sound.isEmpty()) {
            int res = context.getResources().getIdentifier(sound, "raw", context.getPackageName());
            if (res != 0) {
                soundUri = Uri.parse("android.resource://" + context.getPackageName() + "/" + res);
            } else {
                Log.w(TAG, "no raw resource for the notification sound " + sound);
            }
        }
        Notification.Builder builder;
        if (Build.VERSION.SDK_INT >= 26) {
            // A channel's sound is fixed once made, so each sound has its own channel.
            String channelId = soundUri == null ? CHANNEL : SOUND_CHANNEL + sound;
            if (manager.getNotificationChannel(channelId) == null) {
                String name = soundUri == null ? "Notifications" : "Notifications (" + sound + ")";
                NotificationChannel channel = new NotificationChannel(channelId, name, NotificationManager.IMPORTANCE_HIGH);
                channel.setShowBadge(true);
                if (soundUri != null) {
                    channel.setSound(soundUri, new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_NOTIFICATION)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                            .build());
                }
                manager.createNotificationChannel(channel);
            }
            builder = new Notification.Builder(context, channelId);
        } else {
            builder = new Notification.Builder(context);
            builder.setPriority(Notification.PRIORITY_HIGH);
            if (soundUri != null) {
                builder.setDefaults(Notification.DEFAULT_LIGHTS | Notification.DEFAULT_VIBRATE);
                builder.setSound(soundUri);
            } else {
                builder.setDefaults(silent ? Notification.DEFAULT_LIGHTS : Notification.DEFAULT_ALL);
            }
        }
        if (silent && Build.VERSION.SDK_INT >= 26) {
            // The channel's sound and vibration are for every notification in it. A child of a group that alerts
            // only for its summary makes neither, as NotificationCompat's setSilent does it.
            builder.setGroup(SILENT_GROUP).setGroupAlertBehavior(Notification.GROUP_ALERT_SUMMARY);
        }
        int icon = context.getApplicationInfo().icon;
        builder.setSmallIcon(icon != 0 ? icon : android.R.drawable.ic_dialog_info)
                .setContentTitle(title)
                .setAutoCancel(true)
                .setShowWhen(true);
        if (!body.isEmpty()) {
            // Without the style the text is cut after a line or two, also when the user expands the notification.
            builder.setContentText(body).setStyle(new Notification.BigTextStyle().bigText(body));
        }
        if (largeIcon != null) builder.setLargeIcon(largeIcon);
        if (badge > 0) builder.setNumber(badge);
        PendingIntent press = pressIntent(context, id, null, id.hashCode());
        if (press != null) builder.setContentIntent(press);
        for (String[] action : actions) {
            // Intents that differ only in extras share one pending intent unless their codes differ. Ids are often
            // alike (`msg-1`, `msg-1A`), and a digest keeps their codes apart where `String.hashCode` would not.
            byte[] key = (id + '\0' + action[0]).getBytes(StandardCharsets.UTF_8);
            PendingIntent button = pressIntent(context, id, action[0], UUID.nameUUIDFromBytes(key).hashCode());
            if (button == null) break;
            builder.addAction(new Notification.Action.Builder((Icon) null, action[1], button).build());
        }
        try {
            manager.notify(id, NOTIFICATION_ID, builder.build());
            return true;
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot show a notification", e);
            return false;
        }
    }

    /**
     * What a press of the notification {@code id}, or of its button {@code action}, sends: the app's launcher activity
     * with both in its extras, null for an app without one.
     */
    private static PendingIntent pressIntent(Context context, String id, String action, int code) {
        Intent launch = context.getPackageManager().getLaunchIntentForPackage(context.getPackageName());
        if (launch == null) return null;
        launch.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        launch.putExtra(EXTRA, id);
        if (action != null) launch.putExtra(ACTION_EXTRA, action);
        return PendingIntent.getActivity(context, code, launch,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    /**
     * Shows the system's prompt for request {@code request}, or joins the prompt already showing: each request waiting
     * gets the one answer. UI thread.
     */
    private static void ask(Activity activity, Mounter mounter, int request) {
        waiting.add(new Object[] {mounter, request});
        if (waiting.size() > 1) return;
        boolean asked = Permissions.ask(activity, new String[] {Manifest.permission.POST_NOTIFICATIONS}, results -> {
            // Empty: the prompt was cancelled, so the user can still be asked.
            if (results != null && results.length > 0) preferences(activity).edit().putBoolean(ASKED, true).apply();
            answerWaiting();
        });
        // In the background: answered with the state as it is, the user still to be asked.
        if (!asked) answerWaiting();
    }

    /** Answers every request waiting for the prompt with the permission's state now. UI thread. */
    private static void answerWaiting() {
        List<Object[]> answered = new ArrayList<>(waiting);
        waiting.clear();
        for (Object[] w : answered) answerPermission((Mounter) w[0], (Integer) w[1]);
    }
}
