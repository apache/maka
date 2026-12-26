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
#import <CoreGraphics/CoreGraphics.h>
#import <CoreImage/CoreImage.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>

#include <limits.h>
#include <os/lock.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

enum {
    kSampleRate = 16000,
    kFrameWidth = 160,
    kFrameHeight = 120,
    kRowBytes = kFrameWidth * 4,
    kPcmBytes = (kSampleRate * 20 / 1000) * 2,
    kRgbaBytes = kRowBytes * kFrameHeight,
};
static const CGSize kFrameSize = {kFrameWidth, kFrameHeight};

typedef void (*MakaRoomVisit)(void *, const char *, const char *);
typedef void (*MakaRoomEmit)(void *, const uint8_t *, size_t, uint32_t, uint32_t);
typedef void (*MakaRoomRelease)(void *);

static void setError(char **errorOut, NSString *message) {
    if (errorOut == NULL) {
        return;
    }
    const char *utf8 = message.UTF8String;
    *errorOut = strdup(utf8 != NULL ? utf8 : "Unknown media device error");
}

void maka_room_microphones(void *context, MakaRoomVisit visit) {
    @autoreleasepool {
        NSArray<AVCaptureDeviceType> *types;
        if (@available(macOS 14.0, *)) {
            types = @[ AVCaptureDeviceTypeMicrophone, AVCaptureDeviceTypeExternal ];
        } else {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
            types = @[ AVCaptureDeviceTypeBuiltInMicrophone, AVCaptureDeviceTypeExternalUnknown ];
#pragma clang diagnostic pop
        }
        AVCaptureDeviceDiscoverySession *session = [AVCaptureDeviceDiscoverySession
            discoverySessionWithDeviceTypes:types
                                  mediaType:AVMediaTypeAudio
                                   position:AVCaptureDevicePositionUnspecified];
        for (AVCaptureDevice *device in session.devices) {
            const char *uid = device.uniqueID.UTF8String;
            const char *name = device.localizedName.UTF8String;
            if (uid != NULL && name != NULL) {
                visit(context, uid, name);
            }
        }
    }
}

static BOOL authorizeMedia(AVMediaType media, char **errorOut) {
    BOOL isAudio = [media isEqualToString:AVMediaTypeAudio];
    NSString *key = isAudio ? @"NSMicrophoneUsageDescription" : @"NSCameraUsageDescription";
    if ([[NSBundle mainBundle] objectForInfoDictionaryKey:key] == nil) {
        setError(errorOut, [NSString stringWithFormat:@"Maka.app requires %@ to start capture", key]);
        return NO;
    }
    if ([AVCaptureDevice authorizationStatusForMediaType:media] == AVAuthorizationStatusNotDetermined) {
        dispatch_semaphore_t decision = dispatch_semaphore_create(0);
        [AVCaptureDevice requestAccessForMediaType:media
                                 completionHandler:^(BOOL granted) {
                                     (void)granted;
                                     dispatch_semaphore_signal(decision);
                                 }];
        dispatch_semaphore_wait(decision, DISPATCH_TIME_FOREVER);
    }
    if ([AVCaptureDevice authorizationStatusForMediaType:media] != AVAuthorizationStatusAuthorized) {
        setError(errorOut, isAudio ? @"Microphone access denied" : @"Camera access denied");
        return NO;
    }
    return YES;
}

@interface MakaRoomCapture : NSObject <AVCaptureAudioDataOutputSampleBufferDelegate,
                                       AVCaptureVideoDataOutputSampleBufferDelegate> {
    AVCaptureSession *_session;
    void *_context;
    MakaRoomEmit _emit;
    MakaRoomRelease _release;
    dispatch_queue_t _queue;
    uint8_t _pcm[kPcmBytes];
    size_t _filled;
    CIContext *_renderer;
    CGColorSpaceRef _colorSpace;
    NSMutableData *_rgba;
    BOOL _hasLastFrame;
    CMTimeValue _lastFrame;
}

- (instancetype)initWithContext:(void *)context
                           emit:(MakaRoomEmit)emit
                        release:(MakaRoomRelease)release;
- (BOOL)runWithMedia:(AVMediaType)media deviceID:(const char *)deviceID errorOut:(char **)errorOut;
- (void)stop;

@end

@implementation MakaRoomCapture

- (instancetype)initWithContext:(void *)context
                           emit:(MakaRoomEmit)emit
                        release:(MakaRoomRelease)release {
    self = [super init];
    if (self != nil) {
        _session = [[AVCaptureSession alloc] init];
        _context = context;
        _emit = emit;
        _release = release;
        _queue = dispatch_queue_create("org.apache.maka.room.capture", DISPATCH_QUEUE_SERIAL);
    }
    return self;
}

- (void)dealloc {
    if (_colorSpace != NULL) {
        CGColorSpaceRelease(_colorSpace);
    }
    if (_release != NULL) {
        _release(_context);
    }
}

- (BOOL)runWithMedia:(AVMediaType)media deviceID:(const char *)deviceID errorOut:(char **)errorOut {
    if (!authorizeMedia(media, errorOut)) {
        return NO;
    }
    BOOL isAudio = [media isEqualToString:AVMediaTypeAudio];
    AVCaptureDevice *device = nil;
    if (deviceID != NULL) {
        NSString *uid = [NSString stringWithUTF8String:deviceID];
        if (uid != nil) {
            device = [AVCaptureDevice deviceWithUniqueID:uid];
        }
    } else {
        device = [AVCaptureDevice defaultDeviceWithMediaType:media];
    }
    if (device == nil || ![device hasMediaType:media]) {
        setError(errorOut, isAudio ? @"Microphone unavailable" : @"Camera unavailable");
        return NO;
    }
    NSError *err = nil;
    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:&err];
    if (input == nil) {
        setError(errorOut, err.localizedDescription ?: @"Cannot open capture device");
        return NO;
    }
    if (![_session canAddInput:input]) {
        setError(errorOut, @"Cannot add capture input");
        return NO;
    }
    [_session addInput:input];

    AVCaptureOutput *output = nil;
    if (isAudio) {
        AVCaptureAudioDataOutput *audio = [[AVCaptureAudioDataOutput alloc] init];
        audio.audioSettings = @{
            AVFormatIDKey : @(kAudioFormatLinearPCM),
            AVSampleRateKey : @(kSampleRate),
            AVNumberOfChannelsKey : @1,
            AVLinearPCMBitDepthKey : @16,
            AVLinearPCMIsFloatKey : @NO,
            AVLinearPCMIsBigEndianKey : @NO,
        };
        [audio setSampleBufferDelegate:self queue:_queue];
        output = audio;
    } else {
        if ([_session canSetSessionPreset:AVCaptureSessionPresetLow]) {
            _session.sessionPreset = AVCaptureSessionPresetLow;
        }
        AVCaptureVideoDataOutput *video = [[AVCaptureVideoDataOutput alloc] init];
        video.alwaysDiscardsLateVideoFrames = YES;
        [video setSampleBufferDelegate:self queue:_queue];
        output = video;
    }

    if (![_session canAddOutput:output]) {
        setError(errorOut, @"Cannot add capture output");
        return NO;
    }
    [_session addOutput:output];
    [_session startRunning];
    if (!_session.isRunning) {
        [self stop];
        setError(errorOut, @"Could not start capture session");
        return NO;
    }
    return YES;
}

- (void)stop {
    for (AVCaptureOutput *output in _session.outputs) {
        if ([output isKindOfClass:[AVCaptureAudioDataOutput class]]) {
            [(AVCaptureAudioDataOutput *)output setSampleBufferDelegate:nil queue:nil];
        } else if ([output isKindOfClass:[AVCaptureVideoDataOutput class]]) {
            [(AVCaptureVideoDataOutput *)output setSampleBufferDelegate:nil queue:nil];
        }
    }
    [_session stopRunning];
}

- (void)captureOutput:(AVCaptureOutput *)output
    didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
           fromConnection:(AVCaptureConnection *)connection {
    (void)output;
    (void)connection;
    @autoreleasepool {
        CVImageBufferRef image = CMSampleBufferGetImageBuffer(sampleBuffer);
        if (image != NULL) {
            [self handleVideo:image atTime:CMSampleBufferGetPresentationTimeStamp(sampleBuffer)];
            return;
        }
        CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sampleBuffer);
        if (block != NULL) {
            [self handleAudio:block];
        }
    }
}

- (void)handleAudio:(CMBlockBufferRef)block {
    size_t total = CMBlockBufferGetDataLength(block);
    size_t offset = 0;
    while (offset < total) {
        size_t remainingPcm = kPcmBytes - _filled;
        size_t remainingBlock = total - offset;
        size_t count = remainingPcm < remainingBlock ? remainingPcm : remainingBlock;
        OSStatus status = CMBlockBufferCopyDataBytes(block, offset, count, _pcm + _filled);
        if (status != kCMBlockBufferNoErr) {
            _filled = 0;
            NSLog(@"Room PCM copy failed (%d)", (int)status);
            return;
        }
        offset += count;
        _filled += count;
        if (_filled == kPcmBytes) {
            _emit(_context, _pcm, _filled, 0, 0);
            _filled = 0;
        }
    }
}

- (void)handleVideo:(CVPixelBufferRef)pixelBuffer atTime:(CMTime)time {
    CMTimeValue frame = CMTimeConvertScale(time, 10, kCMTimeRoundingMethod_RoundTowardZero).value;
    if (_hasLastFrame && frame == _lastFrame) {
        return;
    }
    _hasLastFrame = YES;
    _lastFrame = frame;

    if (_renderer == nil) {
        _renderer = [CIContext context];
        _colorSpace = CGColorSpaceCreateDeviceRGB();
        _rgba = [NSMutableData dataWithLength:kRgbaBytes];
    }

    CIImage *image = [CIImage imageWithCVPixelBuffer:pixelBuffer];
    CGRect extent = image.extent;
    if (extent.size.width <= 0.0 || extent.size.height <= 0.0) {
        return;
    }
    CGFloat scaleX = kFrameSize.width / extent.size.width;
    CGFloat scaleY = kFrameSize.height / extent.size.height;
    CGFloat scale = scaleX > scaleY ? scaleX : scaleY;
    CIImage *scaled = [image imageByApplyingTransform:CGAffineTransformMakeScale(scale, scale)];
    CGRect scaledExtent = scaled.extent;
    CGPoint origin = CGPointMake(CGRectGetMidX(scaledExtent) - kFrameSize.width / 2.0,
                                 CGRectGetMidY(scaledExtent) - kFrameSize.height / 2.0);
    CGRect bounds = {origin, kFrameSize};
    [_renderer render:scaled
             toBitmap:_rgba.mutableBytes
             rowBytes:(NSInteger)kRowBytes
               bounds:bounds
               format:kCIFormatRGBA8
           colorSpace:_colorSpace];
    _emit(_context, _rgba.bytes, kRgbaBytes, (uint32_t)kFrameSize.width, (uint32_t)kFrameSize.height);
}

@end

void *maka_room_capture_start(bool video,
                              const char *deviceID,
                              void *context,
                              MakaRoomEmit emit,
                              MakaRoomRelease release,
                              char **errorOut) {
    @autoreleasepool {
        MakaRoomCapture *capture = [[MakaRoomCapture alloc] initWithContext:context
                                                                       emit:emit
                                                                    release:release];
        if (capture == nil) {
            if (release != NULL) {
                release(context);
            }
            setError(errorOut, @"Could not allocate capture session");
            return NULL;
        }
        AVMediaType media = video ? AVMediaTypeVideo : AVMediaTypeAudio;
        if (![capture runWithMedia:media deviceID:deviceID errorOut:errorOut]) {
            return NULL;
        }
        return (__bridge_retained void *)capture;
    }
}

void maka_room_capture_stop(void *handle) {
    @autoreleasepool {
        MakaRoomCapture *capture = (__bridge_transfer MakaRoomCapture *)handle;
        [capture stop];
    }
}

@interface MakaPlaybackSlots : NSObject {
    os_unfair_lock _lock;
    NSInteger _available;
}

- (BOOL)take;
- (void)releaseSlot;

@end

@implementation MakaPlaybackSlots

- (instancetype)init {
    self = [super init];
    if (self != nil) {
        _lock = OS_UNFAIR_LOCK_INIT;
        _available = 5;
    }
    return self;
}

- (BOOL)take {
    os_unfair_lock_lock(&_lock);
    if (_available <= 0) {
        os_unfair_lock_unlock(&_lock);
        return NO;
    }
    _available -= 1;
    os_unfair_lock_unlock(&_lock);
    return YES;
}

- (void)releaseSlot {
    os_unfair_lock_lock(&_lock);
    _available += 1;
    os_unfair_lock_unlock(&_lock);
}

@end

@interface MakaRoomOutput : NSObject {
    AVAudioEngine *_engine;
    AVAudioPlayerNode *_player;
    AVAudioFormat *_format;
    MakaPlaybackSlots *_slots;
    BOOL _running;
}

- (instancetype)initWithErrorOut:(char **)errorOut;
- (void)playPCM:(const int16_t *)pcm count:(size_t)count;
- (void)stop;

@end

@implementation MakaRoomOutput

- (instancetype)initWithErrorOut:(char **)errorOut {
    self = [super init];
    if (self != nil) {
        _engine = [[AVAudioEngine alloc] init];
        _player = [[AVAudioPlayerNode alloc] init];
        _format = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:(double)kSampleRate
                                                                 channels:1];
        if (_format == nil) {
            setError(errorOut, @"Could not create audio output format");
            return nil;
        }
        _slots = [[MakaPlaybackSlots alloc] init];
        [_engine attachNode:_player];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        [_engine connect:_player to:_engine.mainMixerNode format:_format];
#pragma clang diagnostic pop
        NSError *err = nil;
        if (![_engine startAndReturnError:&err]) {
            setError(errorOut, err.localizedDescription ?: @"Could not start audio engine");
            return nil;
        }
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
        [_player play];
#pragma clang diagnostic pop
        _running = YES;
    }
    return self;
}

- (void)playPCM:(const int16_t *)pcm count:(size_t)count {
    if (count == 0 || count > UINT32_MAX) {
        return;
    }
    if (![_slots take]) {
        return;
    }
    AVAudioFrameCount frames = (AVAudioFrameCount)count;
    AVAudioPCMBuffer *buffer = [[AVAudioPCMBuffer alloc] initWithPCMFormat:_format
                                                             frameCapacity:frames];
    if (buffer == nil || buffer.floatChannelData == NULL) {
        [_slots releaseSlot];
        return;
    }
    buffer.frameLength = frames;
    float *samples = buffer.floatChannelData[0];
    for (size_t i = 0; i < count; i++) {
        samples[i] = (float)pcm[i] / 32768.0f;
    }
    // Capture only slots so pending playback completions do not retain output past stop.
    MakaPlaybackSlots *slots = _slots;
    [_player scheduleBuffer:buffer
     completionCallbackType:AVAudioPlayerNodeCompletionDataConsumed
          completionHandler:^(AVAudioPlayerNodeCompletionCallbackType callbackType) {
              (void)callbackType;
              [slots releaseSlot];
          }];
}

- (void)stop {
    if (!_running) {
        return;
    }
    _running = NO;
    [_player stop];
    [_engine stop];
}

- (void)dealloc {
    [self stop];
}

@end

void *maka_room_output_start(char **errorOut) {
    @autoreleasepool {
        MakaRoomOutput *output = [[MakaRoomOutput alloc] initWithErrorOut:errorOut];
        if (output == nil) {
            if (errorOut != NULL && *errorOut == NULL) {
                setError(errorOut, @"Could not allocate audio output");
            }
            return NULL;
        }
        return (__bridge_retained void *)output;
    }
}

void maka_room_output_play(void *handle, const int16_t *pcm, size_t count) {
    @autoreleasepool {
        MakaRoomOutput *output = (__bridge MakaRoomOutput *)handle;
        [output playPCM:pcm count:count];
    }
}

void maka_room_output_stop(void *handle) {
    @autoreleasepool {
        MakaRoomOutput *output = (__bridge_transfer MakaRoomOutput *)handle;
        [output stop];
    }
}
