/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <CoreAudio/CoreAudio.h>
#include <mach/mach_time.h>

extern void maka_duplex_input(const float *, size_t);
extern void maka_duplex_render(float *, size_t, size_t);
extern void maka_duplex_fail(void);

// The Core Audio UID is stable across reconnects. Device IDs are only valid for this boot.
char *maka_duplex_default_input(void) {
    @autoreleasepool {
        AudioObjectPropertyAddress property = {kAudioHardwarePropertyDefaultInputDevice,
            kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
        AudioDeviceID device;
        UInt32 size = sizeof(device);
        if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &property, 0, NULL, &size, &device))
            return NULL;
        property.mSelector = kAudioDevicePropertyDeviceUID;
        CFStringRef value = NULL;
        size = sizeof(value);
        if (AudioObjectGetPropertyData(device, &property, 0, NULL, &size, &value))
            return NULL;
        NSString *uid = CFBridgingRelease(value);
        return uid.length ? strdup(uid.UTF8String) : NULL;
    }
}

OSStatus maka_duplex_microphones(void *context, void (*append)(void *, const char *, const char *)) {
    @autoreleasepool {
        AudioObjectPropertyAddress list = {kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal,
                                           kAudioObjectPropertyElementMain};
        UInt32 bytes = 0;
        OSStatus status = AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &list, 0, NULL, &bytes);
        if (status || !bytes) return status;
        NSMutableData *storage = [NSMutableData dataWithLength:bytes];
        status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &list, 0, NULL, &bytes, storage.mutableBytes);
        if (status) return status;
        const AudioDeviceID *devices = storage.bytes;
        for (NSUInteger i = 0; i < bytes / sizeof(AudioDeviceID); i++) {
            AudioObjectPropertyAddress inputs = {kAudioDevicePropertyStreams, kAudioDevicePropertyScopeInput,
                                                 kAudioObjectPropertyElementMain};
            UInt32 streams = 0;
            if (AudioObjectGetPropertyDataSize(devices[i], &inputs, 0, NULL, &streams) || !streams)
                continue;
            AudioObjectPropertyAddress property = {kAudioDevicePropertyDeviceUID, kAudioObjectPropertyScopeGlobal,
                                                   kAudioObjectPropertyElementMain};
            CFStringRef value = NULL;
            UInt32 size = sizeof(value);
            if (AudioObjectGetPropertyData(devices[i], &property, 0, NULL, &size, &value))
                continue;
            NSString *uid = CFBridgingRelease(value);
            property.mSelector = kAudioObjectPropertyName;
            value = NULL;
            if (AudioObjectGetPropertyData(devices[i], &property, 0, NULL, &size, &value))
                continue;
            NSString *name = CFBridgingRelease(value);
            if (uid.length && name.length)
                append(context, uid.UTF8String, name.UTF8String);
        }
        return noErr;
    }
}

typedef struct {
    AudioUnit unit;
    double framesPerTick;
    UInt32 capacity;
    float *input;
} Voice;

static OSStatus playback(void *context, AudioUnitRenderActionFlags *flags,
                         const AudioTimeStamp *time, UInt32 bus, UInt32 n, AudioBufferList *data) {
    (void)flags;
    (void)bus;
    Voice *voice = context;
    // Core Audio supplies the presentation time, including downstream output latency.
    uint64_t now = mach_absolute_time();
    size_t delay = (time->mFlags & kAudioTimeStampHostTimeValid) && time->mHostTime > now
        ? (time->mHostTime - now) * voice->framesPerTick : 0;
    maka_duplex_render(data->mBuffers[0].mData, n, delay);
    return noErr;
}

static OSStatus record(void *context, AudioUnitRenderActionFlags *flags,
                       const AudioTimeStamp *time, UInt32 bus, UInt32 n, AudioBufferList *data) {
    (void)data;
    Voice *voice = context;
    AudioBufferList buffer = {1, {{1, n * (UInt32)sizeof(float), voice->input}}};
    OSStatus status = n <= voice->capacity
        ? AudioUnitRender(voice->unit, flags, time, bus, n, &buffer)
        : kAudioUnitErr_TooManyFramesToProcess;
    if (status) {
        maka_duplex_fail();
        return status;
    }
    maka_duplex_input(voice->input, n);
    return noErr;
}

void maka_duplex_close(Voice *voice) {
    if (voice->unit) {
        AudioOutputUnitStop(voice->unit);
        AudioUnitUninitialize(voice->unit);
        AudioComponentInstanceDispose(voice->unit);
    }
    free(voice->input);
    free(voice);
}

static OSStatus configure(Voice *voice, const char *uid) {
    AudioComponentDescription desc = {kAudioUnitType_Output,
        uid ? kAudioUnitSubType_VoiceProcessingIO : kAudioUnitSubType_DefaultOutput,
        kAudioUnitManufacturer_Apple, 0, 0};
    AudioComponent component = AudioComponentFindNext(NULL, &desc);
    if (!component) return kAudioUnitErr_FailedInitialization;
    OSStatus status = AudioComponentInstanceNew(component, &voice->unit);
    if (status) return status;
    mach_timebase_info_data_t scale;
    mach_timebase_info(&scale);
    voice->framesPerTick = 48000.0 * scale.numer / scale.denom / 1e9;
    // VPIO requires identical client formats on both buses.
    AudioStreamBasicDescription format = {48000, kAudioFormatLinearPCM,
        kAudioFormatFlagsNativeFloatPacked | kAudioFormatFlagIsNonInterleaved, 4, 1, 4, 1, 32, 0};
    AURenderCallbackStruct writer = {playback, voice}, reader = {record, voice};
    UInt32 on = 1, off = 0;
#define SET(prop, scope, bus, value) do { \
    status = AudioUnitSetProperty(voice->unit, prop, kAudioUnitScope_##scope, bus, &value, sizeof(value)); \
    if (status) return status; \
} while (0)
    if (uid) {
        SET(kAudioOutputUnitProperty_EnableIO, Input, 1, on);
        SET(kAudioOutputUnitProperty_EnableIO, Output, 0, on);
        NSString *name = [NSString stringWithUTF8String:uid];
        CFStringRef key = (__bridge CFStringRef)name;
        AudioObjectPropertyAddress property = {kAudioHardwarePropertyTranslateUIDToDevice,
            kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain};
        AudioDeviceID device = kAudioObjectUnknown;
        UInt32 size = sizeof(device);
        status = AudioObjectGetPropertyData(kAudioObjectSystemObject, &property,
            sizeof(key), &key, &size, &device);
        if (status || device == kAudioObjectUnknown) return kAudioHardwareBadDeviceError;
        SET(kAudioOutputUnitProperty_CurrentDevice, Global, 1, device);
        SET(kAudioUnitProperty_StreamFormat, Output, 1, format);
        SET(kAudioOutputUnitProperty_SetInputCallback, Global, 1, reader);
        SET(kAUVoiceIOProperty_BypassVoiceProcessing, Global, 1, off);
        SET(kAUVoiceIOProperty_VoiceProcessingEnableAGC, Global, 1, on);
    }
    SET(kAudioUnitProperty_StreamFormat, Input, 0, format);
    SET(kAudioUnitProperty_SetRenderCallback, Input, 0, writer);
#undef SET
    status = AudioUnitInitialize(voice->unit);
    if (status) return status;
    if (uid) {
        UInt32 size = sizeof(UInt32), bypass = 1;
        status = AudioUnitGetProperty(voice->unit, kAUVoiceIOProperty_BypassVoiceProcessing,
                                      kAudioUnitScope_Global, 1, &bypass, &size);
        if (status || bypass) return status ?: kAudioUnitErr_InvalidPropertyValue;
        status = AudioUnitGetProperty(voice->unit, kAudioUnitProperty_MaximumFramesPerSlice,
                                      kAudioUnitScope_Global, 0, &voice->capacity, &size);
        if (status) return status;
        voice->input = calloc(voice->capacity, sizeof(float));
        if (!voice->input) return memFullErr;
    }
    return AudioOutputUnitStart(voice->unit);
}

const char *maka_duplex_authorize(void) {
    @autoreleasepool {
        if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"])
            return "Maka.app requires NSMicrophoneUsageDescription to start capture";
        if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] == AVAuthorizationStatusNotDetermined) {
            dispatch_semaphore_t ready = dispatch_semaphore_create(0);
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed) {
                (void)allowed;
                dispatch_semaphore_signal(ready);
            }];
            dispatch_semaphore_wait(ready, DISPATCH_TIME_FOREVER);
        }
        if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] != AVAuthorizationStatusAuthorized)
            return "dictation.error.microphone_permission_denied";
        return NULL;
    }
}

Voice *maka_duplex_open(const char *uid, char **error) {
    @autoreleasepool {
        Voice *voice = calloc(1, sizeof(Voice));
        if (!voice) {
            *error = strdup("Audio unit allocation failed");
            return NULL;
        }
        OSStatus status = configure(voice, uid);
        if (status) {
            maka_duplex_close(voice);
            if (status == kAudioHardwareBadDeviceError) {
                *error = strdup("dictation.error.selected_microphone_unavailable");
            } else {
                asprintf(error, "Core Audio %s failed (OSStatus %d)", uid ? "VoiceProcessingIO" : "output", (int)status);
            }
            return NULL;
        }
        return voice;
    }
}
