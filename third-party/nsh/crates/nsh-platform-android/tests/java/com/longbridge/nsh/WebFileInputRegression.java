package com.longbridge.nsh;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import java.util.Arrays;

/**
 * Native instrumentation: what a web page's file input receives from the picker's result ({@code WebBox.chosen}).
 * The picker is any app that takes {@code ACTION_GET_CONTENT}, so a result naming this app's files (a {@code file:}
 * path, its own provider) or content the picker did not grant is left out, in a single URI or a clip. A file the
 * system picker grants takes the same path (checked with the picker on a device).
 */
public final class WebFileInputRegression extends Instrumentation {
    @Override public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        int status = Activity.RESULT_OK;
        try {
            Context context = getTargetContext();
            String own = "content://" + context.getPackageName() + ".files";
            Uri ownFile = Uri.parse(own + context.getFilesDir().getAbsolutePath() + "/secret");
            Uri ownPrivate = Uri.fromFile(new java.io.File(context.getFilesDir(), "secret"));
            Uri ownByUser = Uri.parse("content://0@" + context.getPackageName() + ".files/secret");

            Uri ungranted = Uri.parse("content://media/external/images/media/1");
            expect(context, "file: path", single(ownPrivate), false);
            expect(context, "own provider", single(ownFile), false);
            expect(context, "own provider of a user", single(ownByUser), false);
            expect(context, "not granted", single(ungranted), false);
            expect(context, "clip", clip(ownPrivate, ungranted, ownFile, ownByUser), true);
            expect(context, "no data", null, false);
            result.putString("stream", "WebFileInputRegression: PASS (file:, own provider, not granted, clip, "
                    + "no data)\n");
        } catch (Throwable error) {
            result.putString("stream", "WebFileInputRegression: FAIL " + android.util.Log.getStackTraceString(error));
            status = Activity.RESULT_CANCELED;
        }
        finish(status, result);
    }

    private static Intent single(Uri uri) {
        return new Intent().setData(uri);
    }

    private static Intent clip(Uri... uris) {
        ClipData clip = ClipData.newRawUri(null, uris[0]);
        for (int i = 1; i < uris.length; i++) clip.addItem(new ClipData.Item(uris[i]));
        Intent intent = new Intent();
        intent.setClipData(clip);
        return intent;
    }

    /** {@code data} gives the page nothing. */
    private static void expect(Context context, String name, Intent data, boolean multiple) {
        Uri[] chosen = WebBox.chosen(context, data, multiple);
        if (chosen != null) throw new AssertionError(name + ": the page got " + Arrays.toString(chosen));
    }
}
