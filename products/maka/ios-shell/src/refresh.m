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

extern void maka_refresh_schedule(void);
extern void maka_refresh_start(uint64_t ticket);
extern void maka_refresh_cancel(void);

// The scheduler, lifecycle callbacks and completion all serialize on main.
static BGAppRefreshTask *running;
static uint64_t ticket;
static NSString *identifier;
static uint64_t submission;

void maka_refresh_finish(uint64_t run, bool success) {
    if (!running || run != ticket) return;
    BGAppRefreshTask *task = running;
    running = nil;
    task.expirationHandler = nil;
    [task setTaskCompletedWithSuccess:success];
}

static void expire(uint64_t run) {
    if (!running || run != ticket) return;
    maka_refresh_cancel();
    maka_refresh_finish(run, false);
}

void maka_refresh_submit(bool eligible) {
    BGTaskScheduler *scheduler = BGTaskScheduler.sharedScheduler;
    uint64_t requestID = ++submission;
    if (!eligible) {
        [scheduler cancelTaskRequestWithIdentifier:identifier];
        return;
    }
    // A pending request is already eligible as soon as iOS chooses to run it.
    [scheduler getPendingTaskRequestsWithCompletionHandler:^(NSArray<BGTaskRequest *> *requests) {
        dispatch_async(dispatch_get_main_queue(), ^{
            if (requestID != submission) return;
            for (BGTaskRequest *request in requests)
                if ([request.identifier isEqualToString:identifier]) return;
            BGAppRefreshTaskRequest *request =
                [[BGAppRefreshTaskRequest alloc] initWithIdentifier:identifier];
            NSError *error = nil;
            if (![scheduler submitTaskRequest:request error:&error])
                NSLog(@"Session refresh scheduling failed (%ld)", (long)error.code);
        });
    }];
}

void maka_refresh_install(int (^attach)(void)) {
    identifier = [NSBundle.mainBundle.bundleIdentifier stringByAppendingString:@".sessions"];
    BOOL registered = [BGTaskScheduler.sharedScheduler
        registerForTaskWithIdentifier:identifier usingQueue:dispatch_get_main_queue()
        launchHandler:^(BGTask *task) {
            maka_refresh_schedule();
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
        __block id observer;
        observer = [center addObserverForName:UIApplicationProtectedDataDidBecomeAvailable
            object:nil queue:main usingBlock:^(__unused NSNotification *note) {
                if (attach()) {
                    [NSNotificationCenter.defaultCenter removeObserver:observer];
                    observer = nil;
                }
            }];
    }
    if (!registered) return;
    if (UIApplication.sharedApplication.applicationState != UIApplicationStateBackground)
        maka_refresh_schedule();
    [center addObserverForName:UIApplicationDidEnterBackgroundNotification
        object:nil queue:main usingBlock:^(__unused NSNotification *note) { maka_refresh_schedule(); }];
    [center addObserverForName:UIApplicationWillEnterForegroundNotification
        object:nil queue:main usingBlock:^(__unused NSNotification *note) { expire(ticket); }];
}
