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
#import <Foundation/Foundation.h>
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    size_t utf16_start;
    size_t utf16_len;
    uint64_t audio_ms;
} MakaTtsWordBoundary;

typedef struct {
    int16_t *samples;
    size_t sample_count;
    uint32_t sample_rate;
    MakaTtsWordBoundary *boundaries;
    size_t boundary_count;
    char *error;
} MakaTtsSynthesisResult;

static char *maka_tts_strdup(const char *src) {
    if (!src) {
        return NULL;
    }
    size_t len = strlen(src);
    char *copy = (char *)malloc(len + 1);
    if (!copy) {
        return NULL;
    }
    memcpy(copy, src, len + 1);
    return copy;
}

static bool maka_text_contains_cjk(NSString *text) {
    NSUInteger len = text.length;
    for (NSUInteger i = 0; i < len; i++) {
        unichar ch = [text characterAtIndex:i];
        if ((ch >= 0x4E00 && ch <= 0x9FFF) ||
            (ch >= 0x3400 && ch <= 0x4DBF) ||
            (ch >= 0x3000 && ch <= 0x303F) ||
            (ch >= 0xFF00 && ch <= 0xFFEF)) {
            return true;
        }
    }
    return false;
}

static int16_t maka_clamp_f32_to_i16(float sample) {
    if (!isfinite(sample)) {
        return 0;
    }
    if (sample >= 1.0f) {
        return 32767;
    }
    if (sample <= -1.0f) {
        return -32768;
    }
    return (int16_t)lrintf(sample * 32767.0f);
}

static void maka_resample_linear_i16(
    const float *in_samples,
    size_t in_count,
    double in_rate,
    uint32_t out_rate,
    NSMutableData *out_pcm
) {
    if (in_count == 0 || in_rate <= 0.0 || out_rate == 0) {
        return;
    }
    if (fabs(in_rate - (double)out_rate) < 1.0) {
        int16_t *dst = (int16_t *)malloc(in_count * sizeof(int16_t));
        if (!dst) {
            return;
        }
        for (size_t i = 0; i < in_count; i++) {
            dst[i] = maka_clamp_f32_to_i16(in_samples[i]);
        }
        [out_pcm appendBytes:dst length:in_count * sizeof(int16_t)];
        free(dst);
        return;
    }
    double ratio = in_rate / (double)out_rate;
    size_t out_count = (size_t)llround((double)in_count / ratio);
    if (out_count == 0) {
        return;
    }
    int16_t *dst = (int16_t *)malloc(out_count * sizeof(int16_t));
    if (!dst) {
        return;
    }
    for (size_t i = 0; i < out_count; i++) {
        double src_pos = (double)i * ratio;
        size_t idx = (size_t)src_pos;
        double frac = src_pos - (double)idx;
        float s0 = in_samples[idx < in_count ? idx : in_count - 1];
        float s1 = in_samples[(idx + 1) < in_count ? (idx + 1) : in_count - 1];
        float val = (float)((1.0 - frac) * (double)s0 + frac * (double)s1);
        dst[i] = maka_clamp_f32_to_i16(val);
    }
    [out_pcm appendBytes:dst length:out_count * sizeof(int16_t)];
    free(dst);
}

static AVSpeechSynthesizer *maka_shared_synthesizer(void) {
    static AVSpeechSynthesizer *shared = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        shared = [[AVSpeechSynthesizer alloc] init];
    });
    return shared;
}

static dispatch_semaphore_t maka_synthesizer_mutex(void) {
    static dispatch_semaphore_t mutex = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        mutex = dispatch_semaphore_create(1);
    });
    return mutex;
}

@interface MakaCascadeTtsDelegate : NSObject <AVSpeechSynthesizerDelegate>
@property (nonatomic, strong) NSLock *lock;
@property (nonatomic, strong) NSMutableData *pcmData;
@property (nonatomic, strong) NSMutableData *boundaryData;
@property (nonatomic, strong) AVSpeechUtterance *utterance;
@property (nonatomic, assign) uint32_t targetRate;
@property (nonatomic, assign) BOOL finished;
@property (nonatomic, assign) CFRunLoopRef stopRunLoop;
@property (nonatomic, strong) dispatch_semaphore_t doneSemaphore;
@end

@implementation MakaCascadeTtsDelegate

- (instancetype)initWithTargetRate:(uint32_t)targetRate
                         utterance:(AVSpeechUtterance *)utterance
                       stopRunLoop:(CFRunLoopRef)stopRunLoop {
    self = [super init];
    if (self) {
        _lock = [[NSLock alloc] init];
        _pcmData = [[NSMutableData alloc] init];
        _boundaryData = [[NSMutableData alloc] init];
        _utterance = utterance;
        _targetRate = targetRate;
        _finished = NO;
        _stopRunLoop = stopRunLoop;
        if (_stopRunLoop) {
            CFRetain(_stopRunLoop);
        }
        _doneSemaphore = dispatch_semaphore_create(0);
    }
    return self;
}

- (void)dealloc {
    if (_stopRunLoop) {
        CFRelease(_stopRunLoop);
        _stopRunLoop = NULL;
    }
}

- (BOOL)isFinished {
    [self.lock lock];
    BOOL done = self.finished;
    [self.lock unlock];
    return done;
}

- (void)signalDone {
    [self.lock lock];
    BOOL firstSignal = !self.finished;
    self.finished = YES;
    CFRunLoopRef rl = self.stopRunLoop;
    [self.lock unlock];
    if (firstSignal) {
        dispatch_semaphore_signal(self.doneSemaphore);
        if (rl) {
            CFRunLoopStop(rl);
        }
    }
}

- (void)speechSynthesizer:(AVSpeechSynthesizer *)synthesizer
willSpeakRangeOfSpeechString:(NSRange)characterRange
                utterance:(AVSpeechUtterance *)utterance {
    (void)synthesizer;
    if (utterance != self.utterance) {
        return;
    }
    // `willSpeakRangeOfSpeechString` fires at the START of `characterRange`, so the
    // text strictly before `characterRange.location` has completed by `audioMs`.
    if (characterRange.location == 0) {
        return;
    }
    [self.lock lock];
    size_t sampleCount = self.pcmData.length / sizeof(int16_t);
    uint64_t audioMs = self.targetRate > 0
        ? (uint64_t)sampleCount * 1000ULL / (uint64_t)self.targetRate
        : 0;
    MakaTtsWordBoundary boundary = {
        .utf16_start = 0,
        .utf16_len = characterRange.location,
        .audio_ms = audioMs,
    };
    [self.boundaryData appendBytes:&boundary length:sizeof(MakaTtsWordBoundary)];
    [self.lock unlock];
}

- (void)speechSynthesizer:(AVSpeechSynthesizer *)synthesizer
  didFinishSpeechUtterance:(AVSpeechUtterance *)utterance {
    (void)synthesizer;
    if (utterance != self.utterance) {
        return;
    }
    // Record completion of the final word at the end of synthesized audio.
    [self.lock lock];
    NSUInteger fullLen = utterance.speechString.length;
    if (fullLen > 0 && self.boundaryData.length > 0) {
        size_t sampleCount = self.pcmData.length / sizeof(int16_t);
        uint64_t audioMs = self.targetRate > 0
            ? (uint64_t)sampleCount * 1000ULL / (uint64_t)self.targetRate
            : 0;
        MakaTtsWordBoundary finalBoundary = {
            .utf16_start = 0,
            .utf16_len = fullLen,
            .audio_ms = audioMs,
        };
        [self.boundaryData appendBytes:&finalBoundary length:sizeof(MakaTtsWordBoundary)];
    }
    [self.lock unlock];
    [self signalDone];
}

- (void)speechSynthesizer:(AVSpeechSynthesizer *)synthesizer
  didCancelSpeechUtterance:(AVSpeechUtterance *)utterance {
    (void)synthesizer;
    if (utterance != self.utterance) {
        return;
    }
    [self signalDone];
}

@end

void maka_macos_pump_main_runloop_once(double seconds) {
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, true);
}

int maka_macos_tts_synthesize(
    const char *text_utf8,
    const char *voice_id_utf8,
    uint32_t target_sample_rate,
    MakaTtsSynthesisResult *out_result
) {
    if (!out_result) {
        return -1;
    }
    memset(out_result, 0, sizeof(*out_result));
    if (!text_utf8 || target_sample_rate == 0) {
        out_result->error = maka_tts_strdup("Invalid TTS synthesis arguments");
        return -1;
    }

    dispatch_semaphore_t mutex = maka_synthesizer_mutex();
    dispatch_semaphore_wait(mutex, DISPATCH_TIME_FOREVER);

    int status = 0;
    @autoreleasepool {
        NSString *text = [NSString stringWithUTF8String:text_utf8];
        if (!text || text.length == 0) {
            out_result->sample_rate = target_sample_rate;
            dispatch_semaphore_signal(mutex);
            return 0;
        }

        AVSpeechUtterance *utterance = [AVSpeechUtterance speechUtteranceWithString:text];
        AVSpeechSynthesisVoice *voice = nil;
        if (voice_id_utf8 && voice_id_utf8[0] != '\0') {
            NSString *voiceId = [NSString stringWithUTF8String:voice_id_utf8];
            if (voiceId) {
                voice = [AVSpeechSynthesisVoice voiceWithIdentifier:voiceId];
                if (!voice) {
                    voice = [AVSpeechSynthesisVoice voiceWithLanguage:voiceId];
                }
            }
        }
        if (!voice && maka_text_contains_cjk(text)) {
            voice = [AVSpeechSynthesisVoice voiceWithLanguage:@"zh-CN"];
        }
        if (voice) {
            utterance.voice = voice;
        }

        BOOL onMainThread = [NSThread isMainThread];
        MakaCascadeTtsDelegate *delegate = [[MakaCascadeTtsDelegate alloc]
            initWithTargetRate:target_sample_rate
                     utterance:utterance
                   stopRunLoop:onMainThread ? CFRunLoopGetMain() : NULL];

        void (^startBlock)(void) = ^{
            AVSpeechSynthesizer *synthesizer = maka_shared_synthesizer();
            synthesizer.delegate = delegate;
            [synthesizer writeUtterance:utterance toBufferCallback:^(AVAudioBuffer * _Nonnull buffer) {
                if (!buffer || ![buffer isKindOfClass:[AVAudioPCMBuffer class]]) {
                    [delegate signalDone];
                    return;
                }
                AVAudioPCMBuffer *pcm = (AVAudioPCMBuffer *)buffer;
                AVAudioFrameCount frames = pcm.frameLength;
                if (frames == 0) {
                    [delegate signalDone];
                    return;
                }
                AVAudioFormat *fmt = pcm.format;
                double inRate = fmt.sampleRate;
                AVAudioChannelCount channels = fmt.channelCount;
                if (channels == 0 || inRate <= 0.0) {
                    return;
                }

                float *mono = (float *)malloc((size_t)frames * sizeof(float));
                if (!mono) {
                    return;
                }

                if (pcm.floatChannelData != NULL) {
                    if (fmt.isInterleaved && channels > 1) {
                        const float *src = pcm.floatChannelData[0];
                        for (AVAudioFrameCount f = 0; f < frames; f++) {
                            float acc = 0.0f;
                            for (AVAudioChannelCount c = 0; c < channels; c++) {
                                acc += src[f * channels + c];
                            }
                            mono[f] = acc / (float)channels;
                        }
                    } else {
                        for (AVAudioFrameCount f = 0; f < frames; f++) {
                            float acc = 0.0f;
                            for (AVAudioChannelCount c = 0; c < channels; c++) {
                                acc += pcm.floatChannelData[c][f];
                            }
                            mono[f] = acc / (float)channels;
                        }
                    }
                } else if (pcm.int16ChannelData != NULL) {
                    if (fmt.isInterleaved && channels > 1) {
                        const int16_t *src = pcm.int16ChannelData[0];
                        for (AVAudioFrameCount f = 0; f < frames; f++) {
                            float acc = 0.0f;
                            for (AVAudioChannelCount c = 0; c < channels; c++) {
                                acc += (float)src[f * channels + c] / 32768.0f;
                            }
                            mono[f] = acc / (float)channels;
                        }
                    } else {
                        for (AVAudioFrameCount f = 0; f < frames; f++) {
                            float acc = 0.0f;
                            for (AVAudioChannelCount c = 0; c < channels; c++) {
                                acc += (float)pcm.int16ChannelData[c][f] / 32768.0f;
                            }
                            mono[f] = acc / (float)channels;
                        }
                    }
                } else if (pcm.int32ChannelData != NULL) {
                    const double scale = 2147483648.0;
                    if (fmt.isInterleaved && channels > 1) {
                        const int32_t *src = pcm.int32ChannelData[0];
                        for (AVAudioFrameCount f = 0; f < frames; f++) {
                            double acc = 0.0;
                            for (AVAudioChannelCount c = 0; c < channels; c++) {
                                acc += (double)src[f * channels + c] / scale;
                            }
                            mono[f] = (float)(acc / (double)channels);
                        }
                    } else {
                        for (AVAudioFrameCount f = 0; f < frames; f++) {
                            double acc = 0.0;
                            for (AVAudioChannelCount c = 0; c < channels; c++) {
                                acc += (double)pcm.int32ChannelData[c][f] / scale;
                            }
                            mono[f] = (float)(acc / (double)channels);
                        }
                    }
                } else {
                    free(mono);
                    return;
                }

                [delegate.lock lock];
                maka_resample_linear_i16(mono, (size_t)frames, inRate, target_sample_rate, delegate.pcmData);
                [delegate.lock unlock];
                free(mono);
            }];
        };

        BOOL completed = NO;
        if (onMainThread) {
            startBlock();
            NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:15.0];
            while (![delegate isFinished] && [deadline timeIntervalSinceNow] > 0) {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.01, true);
            }
            completed = [delegate isFinished];
            AVSpeechSynthesizer *synthesizer = maka_shared_synthesizer();
            if (synthesizer.delegate == delegate) {
                synthesizer.delegate = nil;
                if (!completed) {
                    [synthesizer stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
                }
            }
        } else {
            dispatch_async(dispatch_get_main_queue(), startBlock);
            dispatch_time_t timeout = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(15 * NSEC_PER_SEC));
            long waitResult = dispatch_semaphore_wait(delegate.doneSemaphore, timeout);
            completed = (waitResult == 0) && [delegate isFinished];
            // Wait briefly for main-queue cleanup to detach delegate before releasing mutex.
            dispatch_semaphore_t cleanupDone = dispatch_semaphore_create(0);
            dispatch_async(dispatch_get_main_queue(), ^{
                AVSpeechSynthesizer *synthesizer = maka_shared_synthesizer();
                if (synthesizer.delegate == delegate) {
                    synthesizer.delegate = nil;
                    if (!completed) {
                        [synthesizer stopSpeakingAtBoundary:AVSpeechBoundaryImmediate];
                    }
                }
                dispatch_semaphore_signal(cleanupDone);
            });
            dispatch_semaphore_wait(
                cleanupDone,
                dispatch_time(DISPATCH_TIME_NOW, (int64_t)(2 * NSEC_PER_SEC))
            );
        }

        if (!completed) {
            out_result->error = maka_tts_strdup("macOS AVSpeechSynthesizer timed out");
            status = -1;
        } else {
            [delegate.lock lock];
            size_t pcmBytes = delegate.pcmData.length;
            size_t sampleCount = pcmBytes / sizeof(int16_t);
            if (sampleCount > 0) {
                out_result->samples = (int16_t *)malloc(pcmBytes);
                if (!out_result->samples) {
                    [delegate.lock unlock];
                    out_result->error = maka_tts_strdup("Out of memory allocating TTS PCM buffer");
                    dispatch_semaphore_signal(mutex);
                    return -1;
                }
                memcpy(out_result->samples, delegate.pcmData.bytes, pcmBytes);
                out_result->sample_count = sampleCount;
            }
            size_t boundaryBytes = delegate.boundaryData.length;
            size_t boundaryCount = boundaryBytes / sizeof(MakaTtsWordBoundary);
            if (boundaryCount > 0) {
                out_result->boundaries = (MakaTtsWordBoundary *)malloc(boundaryBytes);
                if (out_result->boundaries) {
                    memcpy(out_result->boundaries, delegate.boundaryData.bytes, boundaryBytes);
                    out_result->boundary_count = boundaryCount;
                }
            }
            out_result->sample_rate = target_sample_rate;
            [delegate.lock unlock];
        }
    }

    dispatch_semaphore_signal(mutex);
    return status;
}

void maka_macos_tts_free_result(MakaTtsSynthesisResult *result) {
    if (!result) {
        return;
    }
    free(result->samples);
    free(result->boundaries);
    free(result->error);
    memset(result, 0, sizeof(*result));
}

typedef struct {
    char *identifier;
    char *name;
    char *language;
} MakaTtsVoiceInfo;

typedef struct {
    MakaTtsVoiceInfo *voices;
    size_t count;
} MakaTtsVoiceList;

int maka_macos_tts_list_voices(MakaTtsVoiceList *out_list) {
    if (!out_list) {
        return -1;
    }
    memset(out_list, 0, sizeof(*out_list));
    @autoreleasepool {
        NSArray<AVSpeechSynthesisVoice *> *voices = [AVSpeechSynthesisVoice speechVoices];
        NSUInteger total = voices.count;
        if (total == 0) {
            return 0;
        }
        MakaTtsVoiceInfo *items = (MakaTtsVoiceInfo *)calloc(total, sizeof(MakaTtsVoiceInfo));
        if (!items) {
            return -1;
        }
        size_t written = 0;
        for (AVSpeechSynthesisVoice *voice in voices) {
            const char *ident = voice.identifier.UTF8String;
            const char *name = voice.name.UTF8String;
            const char *lang = voice.language.UTF8String;
            if (!ident || ident[0] == '\0' || !name || name[0] == '\0') {
                continue;
            }
            items[written].identifier = maka_tts_strdup(ident);
            items[written].name = maka_tts_strdup(name);
            items[written].language = maka_tts_strdup(lang ? lang : "");
            if (!items[written].identifier || !items[written].name || !items[written].language) {
                free(items[written].identifier);
                free(items[written].name);
                free(items[written].language);
                items[written].identifier = NULL;
                items[written].name = NULL;
                items[written].language = NULL;
                continue;
            }
            written += 1;
        }
        out_list->voices = items;
        out_list->count = written;
    }
    return 0;
}

void maka_macos_tts_free_voice_list(MakaTtsVoiceList *list) {
    if (!list) {
        return;
    }
    if (list->voices) {
        for (size_t i = 0; i < list->count; i++) {
            free(list->voices[i].identifier);
            free(list->voices[i].name);
            free(list->voices[i].language);
        }
        free(list->voices);
    }
    memset(list, 0, sizeof(*list));
}

char *maka_macos_traditional_to_simplified(const char *text_utf8) {
    if (!text_utf8) {
        return NULL;
    }
    @autoreleasepool {
        NSString *input = [NSString stringWithUTF8String:text_utf8];
        if (!input) {
            return NULL;
        }
        NSString *converted =
            [input stringByApplyingTransform:@"Traditional-Simplified" reverse:NO];
        NSString *result = converted ? converted : input;
        return maka_tts_strdup(result.UTF8String);
    }
}

void maka_macos_free_string(char *ptr) {
    free(ptr);
}
