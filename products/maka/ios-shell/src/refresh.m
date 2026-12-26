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

#import <BackgroundTasks/BackgroundTasks.h>
#import <UIKit/UIKit.h>

extern bool maka_refresh_eligible(bool awaitingUnlock);
extern void maka_refresh_start(uint64_t ticket);
extern void maka_refresh_cancel(void);

// The scheduler, lifecycle callbacks and completion all serialize on main.
static BGAppRefreshTask *running;
static uint64_t ticket;
static NSString *identifier;
static bool expired;
static bool awaitingUnlock;
static bool submitted;

void maka_refresh_finish(uint64_t run, bool success) {
    if (!running || run != ticket) return;
    BGAppRefreshTask *task = running;
    running = nil;
    task.expirationHandler = nil;
    [task setTaskCompletedWithSuccess:success && !expired];
    expired = false;
}

static void expire(uint64_t run) {
    if (!running || run != ticket || expired) return;
    expired = true;
    // Rust completes the ticket once cancelled workers have dropped their calls.
    maka_refresh_cancel();
}

static void schedule(void) {
    BGTaskScheduler *scheduler = BGTaskScheduler.sharedScheduler;
    if (!maka_refresh_eligible(awaitingUnlock)) {
        [scheduler cancelTaskRequestWithIdentifier:identifier];
        submitted = false;
        return;
    }
    // Submit before returning to UIKit. Across launches the same ID replaces
    // a pending request without pushing out an earliest start date.
    if (submitted) return;
    BGAppRefreshTaskRequest *request =
        [[BGAppRefreshTaskRequest alloc] initWithIdentifier:identifier];
    NSError *error = nil;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    // Minimum deployment target is iOS 15; completionHandler variant is iOS 27 SDK-only.
    submitted = [scheduler submitTaskRequest:request error:&error];
#pragma clang diagnostic pop
    if (!submitted) NSLog(@"Session refresh scheduling failed (%ld)", (long)error.code);
}

void maka_refresh_install(int (^attach)(void)) {
    identifier = [NSBundle.mainBundle.bundleIdentifier stringByAppendingString:@".sessions"];
    BOOL registered = [BGTaskScheduler.sharedScheduler
        registerForTaskWithIdentifier:identifier usingQueue:dispatch_get_main_queue()
        launchHandler:^(BGTask *task) {
            submitted = false;
            schedule();
            if (running || UIApplication.sharedApplication.applicationState != UIApplicationStateBackground) {
                [task setTaskCompletedWithSuccess:NO];
                return;
            }
            running = (BGAppRefreshTask *)task;
            uint64_t run = ++ticket;
            task.expirationHandler = ^{
                dispatch_async(dispatch_get_main_queue(), ^{ expire(run); });
            };
            maka_refresh_start(run);
        }];
    if (!registered) NSLog(@"Session refresh registration failed");

    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    NSOperationQueue *main = NSOperationQueue.mainQueue;
    if (!attach() && !UIApplication.sharedApplication.protectedDataAvailable) {
        // A launch before first unlock must still accept and finish the system task.
        awaitingUnlock = true;
        __block id observer;
        observer = [center addObserverForName:UIApplicationProtectedDataDidBecomeAvailable
            object:nil queue:main usingBlock:^(__unused NSNotification *note) {
                awaitingUnlock = false;
                if (attach()) {
                    [NSNotificationCenter.defaultCenter removeObserver:observer];
                    observer = nil;
                }
            }];
    }
    if (!registered) return;
    if (UIApplication.sharedApplication.applicationState != UIApplicationStateBackground)
        schedule();
    [center addObserverForName:UIApplicationDidEnterBackgroundNotification
        object:nil queue:main usingBlock:^(__unused NSNotification *note) { schedule(); }];
    [center addObserverForName:UIApplicationWillEnterForegroundNotification
        object:nil queue:main usingBlock:^(__unused NSNotification *note) { expire(ticket); }];
}
