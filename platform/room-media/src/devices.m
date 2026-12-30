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
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

enum {
    kFrameWidth = 160,
    kFrameHeight = 120,
    kRowBytes = kFrameWidth * 4,
    kRgbaBytes = kRowBytes * kFrameHeight,
};
static const CGSize kFrameSize = {kFrameWidth, kFrameHeight};

typedef void (*MakaRoomEmit)(void *, const uint8_t *, size_t, uint32_t, uint32_t);
typedef void (*MakaRoomRelease)(void *);

static void setError(char **errorOut, NSString *message) {
    if (errorOut == NULL) {
        return;
    }
    const char *utf8 = message.UTF8String;
    *errorOut = strdup(utf8 != NULL ? utf8 : "Unknown media device error");
}

static BOOL authorizeCamera(char **errorOut) {
    NSString *key = @"NSCameraUsageDescription";
    if ([[NSBundle mainBundle] objectForInfoDictionaryKey:key] == nil) {
        setError(errorOut, [NSString stringWithFormat:@"Maka.app requires %@ to start capture", key]);
        return NO;
    }
    if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo] == AVAuthorizationStatusNotDetermined) {
        dispatch_semaphore_t decision = dispatch_semaphore_create(0);
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo
                                 completionHandler:^(BOOL granted) {
                                     (void)granted;
                                     dispatch_semaphore_signal(decision);
                                 }];
        dispatch_semaphore_wait(decision, DISPATCH_TIME_FOREVER);
    }
    if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo] != AVAuthorizationStatusAuthorized) {
        setError(errorOut, @"Camera access denied");
        return NO;
    }
    return YES;
}

@interface MakaRoomCapture : NSObject <AVCaptureVideoDataOutputSampleBufferDelegate> {
    AVCaptureSession *_session;
    void *_context;
    MakaRoomEmit _emit;
    MakaRoomRelease _release;
    dispatch_queue_t _queue;
    CIContext *_renderer;
    CGColorSpaceRef _colorSpace;
    NSMutableData *_rgba;
    BOOL _hasLastFrame;
    CMTimeValue _lastFrame;
}

- (instancetype)initWithContext:(void *)context
                           emit:(MakaRoomEmit)emit
                        release:(MakaRoomRelease)release;
- (BOOL)runWithDeviceID:(const char *)deviceID errorOut:(char **)errorOut;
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

- (BOOL)runWithDeviceID:(const char *)deviceID errorOut:(char **)errorOut {
    if (!authorizeCamera(errorOut)) {
        return NO;
    }
    AVCaptureDevice *device = nil;
    if (deviceID != NULL) {
        NSString *uid = [NSString stringWithUTF8String:deviceID];
        if (uid != nil) {
            device = [AVCaptureDevice deviceWithUniqueID:uid];
        }
    } else {
        device = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
    }
    if (device == nil || ![device hasMediaType:AVMediaTypeVideo]) {
        setError(errorOut, @"Camera unavailable");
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

    if ([_session canSetSessionPreset:AVCaptureSessionPresetLow]) {
        _session.sessionPreset = AVCaptureSessionPresetLow;
    }
    AVCaptureVideoDataOutput *output = [[AVCaptureVideoDataOutput alloc] init];
    output.alwaysDiscardsLateVideoFrames = YES;
    [output setSampleBufferDelegate:self queue:_queue];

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
        [(AVCaptureVideoDataOutput *)output setSampleBufferDelegate:nil queue:nil];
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

void *maka_room_capture_start(const char *deviceID,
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
        if (![capture runWithDeviceID:deviceID errorOut:errorOut]) {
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
