package com.longbridge.nsh;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioManager;
import android.os.Build;

/**
 * Tells one player that its sound is about to come out of the speaker, because the headphones were unplugged or a
 * Bluetooth headset went away ({@code AudioManager.ACTION_AUDIO_BECOMING_NOISY}): it pauses, as Android asks of
 * apps and AVFoundation does by itself. Registered only while the player is heard. On the UI thread.
 */
final class NoisyAudio {
    private final Context context;
    private final BroadcastReceiver receiver;
    private boolean registered;

    NoisyAudio(Context context, Runnable pause) {
        // The app's: a player can outlive the activity it started in.
        this.context = context.getApplicationContext();
        receiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context c, Intent intent) {
                // One already on its way as the player stopped is not for it.
                if (registered) pause.run();
            }
        };
    }

    /** Whether the player is heard now. */
    void heard(boolean heard) {
        if (heard == registered) return;
        registered = heard;
        if (!heard) {
            context.unregisterReceiver(receiver);
            return;
        }
        IntentFilter filter = new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
        if (Build.VERSION.SDK_INT >= 33) context.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
        else context.registerReceiver(receiver, filter);
    }
}
