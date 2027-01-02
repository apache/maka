/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements. See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership. The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License. You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied. See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

#import <Foundation/Foundation.h>
#import <dlfcn.h>

bool maka_activity_available(void) {
    if (@available(iOS 16.1, *)) {
        if (![[NSBundle.mainBundle objectForInfoDictionaryKey:@"NSSupportsLiveActivities"] boolValue]) return false;
        NSURL *directory = NSBundle.mainBundle.builtInPlugInsURL;
        if (!directory) return false;
        NSURL *url = [directory URLByAppendingPathComponent:@"MakaLiveWidget.appex"];
        NSBundle *widget = [NSBundle bundleWithURL:url];
        NSDictionary *entry = [widget objectForInfoDictionaryKey:@"NSExtension"];
        return [[widget objectForInfoDictionaryKey:@"CFBundleExecutable"] isEqualToString:@"MakaLiveWidget"] &&
            [entry[@"NSExtensionPointIdentifier"] isEqualToString:@"com.apple.widgetkit-extension"];
    }
    return false;
}

static void *activityLibrary(void) {
    if (@available(iOS 16.1, *)) {
        if (![[NSBundle.mainBundle objectForInfoDictionaryKey:@"NSSupportsLiveActivities"] boolValue]) return NULL;
        static void *library;
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            NSString *directory = NSBundle.mainBundle.privateFrameworksPath;
            if (!directory) {
                NSLog(@"Live Activity framework directory is missing");
                return;
            }
            NSString *path = [directory stringByAppendingPathComponent:@"MakaLiveActivity.framework/MakaLiveActivity"];
            library = dlopen(path.fileSystemRepresentation, RTLD_NOW | RTLD_LOCAL);
            if (!library) NSLog(@"Live Activity library failed to load: %s", dlerror());
        });
        return library;
    }
    return NULL;
}

void maka_activity_update_tasks(int32_t running, int32_t waiting, double observedAt, bool partial,
                          bool offlineWaiting, bool devicePortrait, uint8_t preset, int32_t hosts,
                          uint8_t waitingSlots, uint8_t first, uint8_t second, uint8_t third,
                          const uint8_t *tasks, size_t tasksLength, const uint8_t *bytes, size_t length) {
    NSData *summary = tasksLength ? [NSData dataWithBytes:tasks length:tasksLength] : nil;
    NSData *png = length ? [NSData dataWithBytes:bytes length:length] : nil;
    dispatch_async(dispatch_get_main_queue(), ^{
        void *library = activityLibrary();
        if (!library) return;
        void (*update)(int32_t, int32_t, double, bool, bool, bool, uint8_t, int32_t,
                       uint8_t, uint8_t, uint8_t, uint8_t, const uint8_t *, size_t, const uint8_t *, size_t) =
            dlsym(library, "maka_live_activity_update_tasks");
        if (update) update(running, waiting, observedAt, partial, offlineWaiting, devicePortrait, preset,
                           hosts, waitingSlots, first, second, third, summary.bytes, summary.length, png.bytes, png.length);
        else NSLog(@"Live Activity library has no update entry point");
    });
}

void maka_activity_control(const char *name) {
    dispatch_async(dispatch_get_main_queue(), ^{
        void *library = activityLibrary();
        if (!library) return;
        void (*control)(void) = dlsym(library, name);
        if (control) control();
        else NSLog(@"Live Activity library has no %s entry point", name);
    });
}
