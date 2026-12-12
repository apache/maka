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
#import <VisionKit/VisionKit.h>

typedef NS_ENUM(int32_t, ScanStatus) {
    ScanSuccess = 0, ScanCancelled = 1, ScanFailed = 2, ScanTooLarge = 3, ScanCameraDenied = 4
};
typedef void (^ScanReply)(ScanStatus, const uint8_t *, size_t);

bool maka_scan_available(void) {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    return (status == AVAuthorizationStatusAuthorized || status == AVAuthorizationStatusNotDetermined)
        && VNDocumentCameraViewController.isSupported;
}

typedef struct {
    __unsafe_unretained NSMutableData *bytes;
    size_t limit;
    bool overflow;
} PDFSink;

static size_t writePDF(void *info, const void *buffer, size_t count) {
    PDFSink *sink = info;
    if (count > sink->limit - sink->bytes.length) sink->overflow = true;
    // Core Graphics must be allowed to finish closing the context even on overflow.
    if (!sink->overflow) [sink->bytes appendBytes:buffer length:count];
    return count;
}

static CGImageRef pageImage(UIImage *page) CF_RETURNS_RETAINED {
    CGFloat width = page.size.width * page.scale, height = page.size.height * page.scale;
    if (!(width >= 1 && height >= 1 && width * height <= 50000000)) return NULL;
    CGFloat factor = MIN(1, 2048 / MAX(width, height));
    CGRect bounds = CGRectMake(0, 0, MAX(1, round(width * factor)), MAX(1, round(height * factor)));
    UIGraphicsImageRendererFormat *format = [UIGraphicsImageRendererFormat defaultFormat];
    format.scale = 1;
    format.opaque = YES;
    format.preferredRange = UIGraphicsImageRendererFormatRangeStandard;
    UIGraphicsImageRenderer *renderer = [[UIGraphicsImageRenderer alloc] initWithBounds:bounds format:format];
    NSData *jpeg = [renderer JPEGDataWithCompressionQuality:0.82 actions:^(__unused UIGraphicsImageRendererContext *context) {
        // Drawing applies UIImage orientation and avoids carrying source metadata into the PDF.
        [page drawInRect:bounds];
    }];
    if (!jpeg.length) return NULL;
    CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)jpeg);
    if (!provider) return NULL;
    CGImageRef image = CGImageCreateWithJPEGDataProvider(provider, NULL, false, kCGRenderingIntentDefault);
    CGDataProviderRelease(provider);
    return image;
}

@interface MakaDocumentScan : NSObject <VNDocumentCameraViewControllerDelegate>
@property(nonatomic, weak) VNDocumentCameraViewController *camera;
@property(nonatomic, copy) ScanReply reply;
@property(nonatomic) size_t limit;
@property(atomic) BOOL cancelled;
@end

@implementation MakaDocumentScan

- (void)invalidate {
    self.reply = nil;
    self.cancelled = YES;
    self.camera.delegate = nil;
    [NSNotificationCenter.defaultCenter removeObserver:self];
}

- (void)finish:(ScanStatus)status data:(NSData *)data {
    ScanReply reply = self.reply;
    if (!reply) return;
    [self invalidate];
    VNDocumentCameraViewController *camera = self.camera;
    if (!camera.isBeingPresented) {
        [camera.presentingViewController dismissViewControllerAnimated:!UIAccessibilityIsReduceMotionEnabled()
                                                          completion:nil];
    }
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        reply(status, data.bytes, data.length);
    });
}

- (void)enteredBackground:(NSNotification *)notification {
    [self cancel];
}

- (void)cancel {
    [self finish:ScanCancelled data:nil];
}

- (void)documentCameraViewControllerDidCancel:(VNDocumentCameraViewController *)controller {
    [self cancel];
}

- (void)documentCameraViewController:(VNDocumentCameraViewController *)controller
                    didFailWithError:(NSError *)error {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    BOOL denied = status == AVAuthorizationStatusDenied || status == AVAuthorizationStatusRestricted;
    [self finish:denied ? ScanCameraDenied : ScanFailed data:nil];
}

- (ScanStatus)render:(VNDocumentCameraScan *)scan into:(NSMutableData *)pdf limit:(size_t)limit {
    PDFSink sink = {pdf, limit, false};
    CGDataConsumerCallbacks callbacks = {writePDF, NULL};
    CGDataConsumerRef consumer = CGDataConsumerCreate(&sink, &callbacks);
    if (!consumer) return ScanFailed;
    CGContextRef context = CGPDFContextCreate(consumer, NULL, NULL);
    CGDataConsumerRelease(consumer);
    if (!context) return ScanFailed;
    ScanStatus status = ScanSuccess;
    for (NSUInteger i = 0; i < scan.pageCount && !sink.overflow; i++) {
        @autoreleasepool {
            if (self.cancelled) {
                status = ScanCancelled;
                break;
            }
            CGImageRef image = pageImage([scan imageOfPageAtIndex:i]);
            if (!image) {
                status = ScanFailed;
                break;
            }
            CGRect page = CGRectMake(0, 0, CGImageGetWidth(image) / 2.0, CGImageGetHeight(image) / 2.0);
            CGContextBeginPage(context, &page);
            CGContextDrawImage(context, page, image);
            CGContextEndPage(context);
            CGImageRelease(image);
        }
    }
    CGPDFContextClose(context);
    CGContextRelease(context);
    return sink.overflow ? ScanTooLarge : status;
}

- (void)documentCameraViewController:(VNDocumentCameraViewController *)controller
                   didFinishWithScan:(VNDocumentCameraScan *)scan {
    if (!scan.pageCount || scan.pageCount > 10) {
        [self finish:scan.pageCount ? ScanTooLarge : ScanFailed data:nil];
        return;
    }
    controller.delegate = nil;
    controller.view.userInteractionEnabled = NO;
    UIActivityIndicatorView *spinner = [[UIActivityIndicatorView alloc]
        initWithActivityIndicatorStyle:UIActivityIndicatorViewStyleLarge];
    spinner.center = CGPointMake(CGRectGetMidX(controller.view.bounds), CGRectGetMidY(controller.view.bounds));
    spinner.autoresizingMask = UIViewAutoresizingFlexibleLeftMargin | UIViewAutoresizingFlexibleRightMargin |
                               UIViewAutoresizingFlexibleTopMargin | UIViewAutoresizingFlexibleBottomMargin;
    [controller.view addSubview:spinner];
    [spinner startAnimating];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSMutableData *pdf = [NSMutableData data];
        ScanStatus status = [self render:scan into:pdf limit:self.limit];
        dispatch_async(dispatch_get_main_queue(), ^{
            UIWindowScene *scene = self.camera.viewIfLoaded.window.windowScene;
            if (!scene || scene.activationState != UISceneActivationStateForegroundActive) {
                [self cancel];
            } else {
                [self finish:status data:status == ScanSuccess ? pdf : nil];
            }
        });
    });
}
@end

void *maka_scan_start(UIViewController *presenter, size_t limit, ScanReply reply) {
    UIWindow *window = presenter.viewIfLoaded.window;
    if (!window.isKeyWindow || !window.windowScene ||
        window.windowScene.activationState != UISceneActivationStateForegroundActive ||
        presenter.presentedViewController || presenter.isBeingDismissed || presenter.isBeingPresented ||
        [presenter isKindOfClass:VNDocumentCameraViewController.class] || !maka_scan_available()) {
        return NULL;
    }
    MakaDocumentScan *session = [MakaDocumentScan new];
    session.reply = reply;
    session.limit = limit;
    VNDocumentCameraViewController *camera = [VNDocumentCameraViewController new];
    session.camera = camera;
    camera.delegate = session;
    camera.modalPresentationStyle = UIModalPresentationFullScreen;
    [NSNotificationCenter.defaultCenter addObserver:session selector:@selector(enteredBackground:)
        name:UISceneDidEnterBackgroundNotification object:window.windowScene];
    [presenter presentViewController:camera animated:!UIAccessibilityIsReduceMotionEnabled() completion:^{
        // A chat can disappear mid-transition, when UIKit refuses dismissal.
        if (session.cancelled) {
            [camera.presentingViewController dismissViewControllerAnimated:NO completion:nil];
        }
    }];
    if (!camera.presentingViewController) {
        [session invalidate];
        return NULL;
    }
    return (__bridge_retained void *)session;
}

void maka_scan_release(void *handle) {
    MakaDocumentScan *session = (__bridge_transfer MakaDocumentScan *)handle;
    [session cancel];
}
