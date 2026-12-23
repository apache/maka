package com.longbridge.nsh;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ApplicationInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.drawable.Icon;
import android.media.MediaMetadata;
import android.media.session.MediaSession;
import android.media.session.PlaybackState;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import java.nio.ByteBuffer;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * {@code MediaSession} of {@code nsh}: binds the running app's metadata, playback state and transport handlers to an
 * {@link MediaSession} and a silent {@link Notification.MediaStyle} notification so Android's shade, lock screen, Quick
 * Settings media player and Bluetooth/wired headsets recognize and drive playback. No foreground service is started.
 *
 * <p>One instance per {@link Mounter}, on the UI thread, released when the app stops or the view disables media
 * sessions. Uses the application context for the session and action receiver so configuration-change activity
 * recreations ({@link NshView#leaveActivity}) never retain an old {@code Activity}.
 */
final class MediaSessions {
    private static final String TAG = "nsh";
    private static final String CHANNEL = "com.longbridge.nsh.media";
    private static final String EXTRA_ACTION = "action";
    private static final int NOTIFICATION_ID = 2;
    private static final AtomicInteger NEXT_ID = new AtomicInteger(1);

    private final Mounter mounter;
    private final Context appContext;
    private final int instanceId = NEXT_ID.getAndIncrement();
    private final String notificationTag = "com.longbridge.nsh.media." + instanceId;
    private final String broadcastAction = "com.longbridge.nsh.MEDIA_ACTION." + instanceId;
    private final MediaSessionModel model = new MediaSessionModel();

    private MediaSession session;
    private boolean notificationShown;
    private boolean receiverRegistered;
    private boolean released;

    private int cachedIconSize;
    private Icon playIcon;
    private Icon pauseIcon;
    private Icon stopIcon;

    private final BroadcastReceiver receiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (intent == null || !broadcastAction.equals(intent.getAction())) return;
            String action = intent.getStringExtra(EXTRA_ACTION);
            if (action != null) dispatch(action);
        }
    };

    MediaSessions(Mounter mounter) {
        this.mounter = mounter;
        Context app = mounter.context.getApplicationContext();
        this.appContext = app != null ? app : mounter.context;
    }

    /** Applies one command written by {@code encode.rs} (opcode 71). UI thread. */
    void command(ByteBuffer b, Object[] objects) {
        if (released) return;
        if (model.apply(b, objects)) sync();
    }

    /** Tears down the session, notification and receiver for good. UI thread. */
    void release() {
        released = true;
        model.clear();
        teardown();
    }

    private void dispatch(String action) {
        if (released || !model.accepts(action) || mounter.handle() == 0) return;
        mounter.eventMap(1, Native.MEDIA_SESSION, new String[] {"action"}, new Object[] {action});
    }

    private void sync() {
        if (!model.active()) {
            teardown();
            return;
        }
        MediaSession current = ensureSession();
        if (current == null) return;

        if (model.title != null) {
            MediaMetadata.Builder meta = new MediaMetadata.Builder()
                    .putString(MediaMetadata.METADATA_KEY_TITLE, model.title);
            if (model.artist != null) meta.putString(MediaMetadata.METADATA_KEY_ARTIST, model.artist);
            if (model.album != null) meta.putString(MediaMetadata.METADATA_KEY_ALBUM, model.album);
            current.setMetadata(meta.build());
        } else {
            current.setMetadata(null);
        }

        long actions = 0;
        if (model.canPlay) actions |= PlaybackState.ACTION_PLAY;
        if (model.canPause) actions |= PlaybackState.ACTION_PAUSE;
        if (model.canStop) actions |= PlaybackState.ACTION_STOP;
        if (model.canPlay && model.canPause) actions |= PlaybackState.ACTION_PLAY_PAUSE;

        int state;
        float speed;
        if (model.playbackState == MediaSessionModel.STATE_PLAYING) {
            state = PlaybackState.STATE_PLAYING;
            speed = 1.0f;
        } else if (model.playbackState == MediaSessionModel.STATE_PAUSED) {
            state = PlaybackState.STATE_PAUSED;
            speed = 0.0f;
        } else {
            state = PlaybackState.STATE_NONE;
            speed = 0.0f;
        }
        current.setPlaybackState(new PlaybackState.Builder()
                .setActions(actions)
                .setState(state, PlaybackState.PLAYBACK_POSITION_UNKNOWN, speed)
                .build());
        if (!current.isActive()) current.setActive(true);

        if (model.showsNotification()) {
            showNotification(current);
        } else {
            cancelNotification();
        }
    }

    private MediaSession ensureSession() {
        if (session != null) return session;
        try {
            MediaSession created = new MediaSession(appContext, "nsh");
            created.setCallback(new MediaSession.Callback() {
                @Override
                public void onPlay() {
                    dispatch("play");
                }

                @Override
                public void onPause() {
                    dispatch("pause");
                }

                @Override
                public void onStop() {
                    dispatch("stop");
                }
            }, new Handler(Looper.getMainLooper()));
            PendingIntent launch = launchIntent();
            if (launch != null) created.setSessionActivity(launch);
            session = created;
            return created;
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot create MediaSession", e);
            return null;
        }
    }

    private void showNotification(MediaSession current) {
        NotificationManager manager = (NotificationManager) appContext.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager == null) return;
        try {
            if (manager.getNotificationChannel(CHANNEL) == null) {
                NotificationChannel channel = new NotificationChannel(
                        CHANNEL, "Playback", NotificationManager.IMPORTANCE_LOW);
                channel.setShowBadge(false);
                channel.setSound(null, null);
                channel.enableVibration(false);
                manager.createNotificationChannel(channel);
            }
            String[] actions = model.notificationActions();
            if (actions.length > 0) ensureReceiver();

            int smallIcon = appContext.getApplicationInfo().icon;
            String title = model.title != null && !model.title.isEmpty() ? model.title : appLabel();
            String subtitle = model.subtitle();
            Notification.Builder builder = new Notification.Builder(appContext, CHANNEL)
                    .setSmallIcon(smallIcon != 0 ? smallIcon : android.R.drawable.ic_media_play)
                    .setContentTitle(title)
                    .setVisibility(Notification.VISIBILITY_PUBLIC)
                    .setCategory(Notification.CATEGORY_TRANSPORT)
                    .setOngoing(model.playbackState == MediaSessionModel.STATE_PLAYING)
                    .setShowWhen(false);
            if (!subtitle.isEmpty()) builder.setContentText(subtitle);
            PendingIntent launch = launchIntent();
            if (launch != null) builder.setContentIntent(launch);

            for (int i = 0; i < actions.length; i++) {
                String action = actions[i];
                Intent intent = new Intent(broadcastAction)
                        .setPackage(appContext.getPackageName())
                        .putExtra(EXTRA_ACTION, action);
                PendingIntent pending = PendingIntent.getBroadcast(
                        appContext,
                        instanceId * 8 + actionCode(action),
                        intent,
                        PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
                builder.addAction(new Notification.Action.Builder(
                        iconFor(action), actionLabel(action), pending).build());
            }

            Notification.MediaStyle style = new Notification.MediaStyle()
                    .setMediaSession(current.getSessionToken());
            if (actions.length == 1) {
                style.setShowActionsInCompactView(0);
            } else if (actions.length >= 2) {
                style.setShowActionsInCompactView(0, 1);
            }
            builder.setStyle(style);

            manager.notify(notificationTag, NOTIFICATION_ID, builder.build());
            notificationShown = true;
        } catch (RuntimeException e) {
            Log.w(TAG, "cannot post media notification", e);
        }
    }

    private void cancelNotification() {
        if (!notificationShown) return;
        notificationShown = false;
        NotificationManager manager = (NotificationManager) appContext.getSystemService(Context.NOTIFICATION_SERVICE);
        if (manager != null) {
            try {
                manager.cancel(notificationTag, NOTIFICATION_ID);
            } catch (RuntimeException ignored) {
            }
        }
    }

    @SuppressWarnings("UnspecifiedRegisterReceiverFlag")
    private void ensureReceiver() {
        if (receiverRegistered) return;
        IntentFilter filter = new IntentFilter(broadcastAction);
        if (Build.VERSION.SDK_INT >= 33) {
            appContext.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        } else {
            appContext.registerReceiver(receiver, filter);
        }
        receiverRegistered = true;
    }

    private void teardown() {
        cancelNotification();
        if (receiverRegistered) {
            receiverRegistered = false;
            try {
                appContext.unregisterReceiver(receiver);
            } catch (IllegalArgumentException ignored) {
            }
        }
        if (session != null) {
            MediaSession old = session;
            session = null;
            try {
                old.setCallback(null);
                old.setActive(false);
            } catch (RuntimeException ignored) {
            }
            old.release();
        }
    }

    private PendingIntent launchIntent() {
        Intent launch = appContext.getPackageManager().getLaunchIntentForPackage(appContext.getPackageName());
        if (launch == null) return null;
        launch.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        return PendingIntent.getActivity(
                appContext,
                instanceId * 8,
                launch,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private String appLabel() {
        ApplicationInfo info = appContext.getApplicationInfo();
        CharSequence label = info != null ? appContext.getPackageManager().getApplicationLabel(info) : null;
        return label != null && label.length() > 0 ? label.toString() : "Playback";
    }

    private static int actionCode(String action) {
        if ("play".equals(action)) return 1;
        if ("pause".equals(action)) return 2;
        return 3;
    }

    private static String actionLabel(String action) {
        if ("play".equals(action)) return "Play";
        if ("pause".equals(action)) return "Pause";
        return "Stop";
    }

    private Icon iconFor(String action) {
        int size = Math.max(24, Math.round(24 * mounter.density));
        if (size != cachedIconSize) {
            cachedIconSize = size;
            playIcon = drawIcon(size, "play");
            pauseIcon = drawIcon(size, "pause");
            stopIcon = drawIcon(size, "stop");
        }
        if ("play".equals(action)) return playIcon;
        if ("pause".equals(action)) return pauseIcon;
        return stopIcon;
    }

    private static Icon drawIcon(int size, String action) {
        Bitmap bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
        Canvas canvas = new Canvas(bitmap);
        Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        paint.setColor(0xffffffff);
        paint.setStyle(Paint.Style.FILL);
        float s = size / 24f;
        if ("play".equals(action)) {
            Path p = new Path();
            p.moveTo(8f * s, 5f * s);
            p.lineTo(8f * s, 19f * s);
            p.lineTo(19f * s, 12f * s);
            p.close();
            canvas.drawPath(p, paint);
        } else if ("pause".equals(action)) {
            canvas.drawRect(6f * s, 5f * s, 10f * s, 19f * s, paint);
            canvas.drawRect(14f * s, 5f * s, 18f * s, 19f * s, paint);
        } else {
            canvas.drawRect(6f * s, 6f * s, 18f * s, 18f * s, paint);
        }
        return Icon.createWithBitmap(bitmap);
    }
}
