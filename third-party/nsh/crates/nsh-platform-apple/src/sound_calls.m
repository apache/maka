// The AVAudioEngine calls of `audio.rs` that raise an exception when the
// output goes away under them ("player did not see an IO cycle." while a Mac
// wakes up briefly), which would end the app. Each is caught here, where no
// Rust frame lies between: an exception must not reach one in an app built
// with `panic = "abort"`.
//
// Each returns null, or why it failed (autoreleased). The classes are not
// named, only messaged: AVFoundation is loaded at its first use, not linked.
//
// The names leave out the `nsh_` prefix, as in `os_log.c`.

#import <AVFoundation/AVFoundation.h>

// macOS 27's replacements return an error instead of raising; they are not on
// the systems before it.
#pragma clang diagnostic ignored "-Wdeprecated-declarations"

#define INTERNAL __attribute__((visibility("hidden")))

// Kept past the exception itself, which goes when its `@catch` ends.
static NSString *reason_of(NSException *exception) {
    return [[(exception.reason ?: exception.name) retain] autorelease];
}

// Makes the engine's mixer, which connects it to the output.
INTERNAL NSString *platform_apple_sound_mixer(AVAudioEngine *engine) {
    @try {
        (void)engine.mainMixerNode;
        return nil;
    } @catch (NSException *exception) {
        return reason_of(exception);
    }
}

INTERNAL NSString *platform_apple_sound_start(AVAudioEngine *engine) {
    @try {
        NSError *error = nil;
        if ([engine startAndReturnError:&error]) {
            return nil;
        }
        return error.localizedDescription ?: @"unknown error";
    } @catch (NSException *exception) {
        return reason_of(exception);
    }
}

INTERNAL NSString *platform_apple_sound_attach(AVAudioEngine *engine, AVAudioNode *player,
                                               AVAudioNode *varispeed) {
    @try {
        [engine attachNode:player];
        [engine attachNode:varispeed];
        return nil;
    } @catch (NSException *exception) {
        return reason_of(exception);
    }
}

// The player to the varispeed, the varispeed to the mixer, which converts.
INTERNAL NSString *platform_apple_sound_connect(AVAudioEngine *engine, AVAudioNode *player,
                                                AVAudioNode *varispeed, AVAudioFormat *format) {
    @try {
        // The varispeed's input and output must have the same channel count:
        // while its output is still connected with a previous format,
        // connecting its input with another one raises
        // kAudioUnitErr_FormatNotSupported (-10868).
        [engine disconnectNodeOutput:varispeed];
        [engine connect:player to:varispeed format:format];
        [engine connect:varispeed to:engine.mainMixerNode format:format];
        return nil;
    } @catch (NSException *exception) {
        return reason_of(exception);
    }
}

// Plays `buffer` in place of what the player was playing. `completion` runs
// once the output played it, or the player stopped.
INTERNAL NSString *
platform_apple_sound_play(AVAudioPlayerNode *player, AVAudioPCMBuffer *buffer,
                          AVAudioPlayerNodeCompletionHandler completion) {
    @try {
        [player scheduleBuffer:buffer
                            atTime:nil
                           options:AVAudioPlayerNodeBufferInterrupts
            completionCallbackType:AVAudioPlayerNodeCompletionDataPlayedBack
                 completionHandler:completion];
        [player play];
        return nil;
    } @catch (NSException *exception) {
        return reason_of(exception);
    }
}
