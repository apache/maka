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

#import <ApplicationServices/ApplicationServices.h>
#import <AVFoundation/AVFoundation.h>
#import <AppKit/AppKit.h>
#import <Security/Security.h>

typedef void (*Completion)(void *, const char *, const char *);
static NSDictionary *keyItem(void) {
    return @{
        (__bridge id)kSecClass : (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService : @"org.apache.maka.dictation",
        (__bridge id)kSecAttrAccount : @"deepseek"
    };
}

static NSString *legacyKey(NSError **error) {
    NSMutableDictionary *query = keyItem().mutableCopy;
    query[(__bridge id)kSecReturnData] = @YES;
    CFTypeRef result = NULL;
    OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
    if (status == errSecSuccess)
        return [[NSString alloc] initWithData:CFBridgingRelease(result) encoding:NSUTF8StringEncoding];
    if (status == errSecItemNotFound)
        return NSProcessInfo.processInfo.environment[@"DEEPSEEK_API_KEY"];
    *error = [NSError errorWithDomain:NSOSStatusErrorDomain code:status userInfo:nil];
    return nil;
}

// A first click or an accessibility press can arrive before AppKit assigns a key window.
static NSWindow *dictationWindow(void) {
    for (NSWindow *window in NSApp.orderedWindows) {
        if (window.visible && window.canBecomeMainWindow && !window.sheetParent &&
            ![window isKindOfClass:NSPanel.class])
            return window;
    }
    return nil;
}

bool maka_has_dictation_key(void) {
    NSError *error = nil;
    return legacyKey(&error).length > 0;
}

void maka_dictation_prepare(bool modelConnection, bool quickLauncher, void *context, Completion done) {
    dispatch_async(dispatch_get_main_queue(), ^{
        // The launcher owns cancellation through its popup lifetime. It may still be
        // opening when the hotkey starts capture, and must leave the foreground app alone.
        if (!quickLauncher) {
            NSWindow *window = dictationWindow();
            if (!window.visible || window.sheetParent || window.attachedSheet) {
                done(context, NULL, "dictation.error.chat_window_required");
                return;
            }
            [NSApp activateIgnoringOtherApps:YES];
            [window makeKeyAndOrderFront:nil];
        }
        if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]) {
            done(context, NULL, "dictation.error.app_bundle_required");
            return;
        }
        NSError *lookupError = nil;
        NSString *stored = modelConnection ? @"model" : legacyKey(&lookupError);
        if (lookupError) {
            done(context, NULL, lookupError.localizedDescription.UTF8String);
            return;
        }
        if (stored.length) {
            if (!quickLauncher) {
                // The composer authorizes separately. A changed grant must never start a new system
                // prompt (or capture audio after a pending prompt) on its recording path.
                if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio] != AVAuthorizationStatusAuthorized) {
                    done(context, NULL, "dictation.error.microphone_permission_denied");
                    return;
                }
                done(context, stored.UTF8String, NULL);
                return;
            }
            [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed) {
                done(context, allowed ? stored.UTF8String : NULL,
                     allowed ? NULL : "dictation.error.microphone_permission_denied");
            }];
            return;
        }
        done(context, NULL, "dictation.error.model_connection_required");
    });
}

int maka_microphone_status(void) {
    return (int)[AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
}

// AVFoundation owns the completion block until the decision arrives.
void maka_request_microphone(void *context, void (*complete)(void *, bool)) {
    if (![NSBundle.mainBundle objectForInfoDictionaryKey:@"NSMicrophoneUsageDescription"]) {
        complete(context, false);
    } else if (maka_microphone_status() != AVAuthorizationStatusNotDetermined) {
        complete(context, true);
    } else {
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL allowed) {
            (void)allowed; // The settings page reads the authorization status after completion.
            complete(context, true);
        }];
    }
}

void maka_request_accessibility(void) {
    AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)@{
        (__bridge NSString *)kAXTrustedCheckOptionPrompt: @YES
    });
}
