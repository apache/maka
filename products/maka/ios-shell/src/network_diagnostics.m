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

#import <Foundation/Foundation.h>
#import <Network/Network.h>
#include <ifaddrs.h>
#include <netdb.h>
#include <net/if.h>

static NSString *diagnosticJSON(NSDictionary *fields) {
    NSData *data = [NSJSONSerialization dataWithJSONObject:fields options:0 error:NULL];
    return [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
}

void maka_log_environment(void (^report)(NSString *)) {
    @autoreleasepool {
        NSDictionary *info = NSBundle.mainBundle.infoDictionary;
        report(diagnosticJSON(@{
            @"app": info[@"CFBundleIdentifier"] ?: NSNull.null,
            @"version": info[@"CFBundleShortVersionString"] ?: NSNull.null,
            @"build": info[@"CFBundleVersion"] ?: NSNull.null,
            @"os": NSProcessInfo.processInfo.operatingSystemVersionString,
            @"zone": NSTimeZone.localTimeZone.name,
            @"utcOffsetSeconds": @(NSTimeZone.localTimeZone.secondsFromGMT)
        }));
    }
}

void *maka_log_monitor(void (^report)(NSString *)) {
    nw_path_monitor_t monitor = nw_path_monitor_create();
    dispatch_queue_t queue = dispatch_queue_create("maka.diagnostics.path", NULL);
    __block BOOL stopped = NO;
    nw_path_monitor_set_queue(monitor, queue);
    nw_path_monitor_set_update_handler(monitor, ^(nw_path_t path) {
        if (stopped) return;
        @autoreleasepool {
            NSMutableArray *types = [NSMutableArray array];
            if (nw_path_uses_interface_type(path, nw_interface_type_wifi)) [types addObject:@"Wi-Fi"];
            if (nw_path_uses_interface_type(path, nw_interface_type_cellular)) [types addObject:@"cellular"];
            if (nw_path_uses_interface_type(path, nw_interface_type_wired)) [types addObject:@"wired"];
            if (nw_path_uses_interface_type(path, nw_interface_type_other)) [types addObject:@"other"];
            NSMutableArray *local = [NSMutableArray array];
            struct ifaddrs *list = NULL;
            int status = getifaddrs(&list);
            if (status == 0) {
                for (struct ifaddrs *it = list; it; it = it->ifa_next) {
                    struct sockaddr *a = it->ifa_addr;
                    if (!a || !(it->ifa_flags & IFF_UP) ||
                        (a->sa_family != AF_INET && a->sa_family != AF_INET6)) continue;
                    char host[NI_MAXHOST];
                    if (getnameinfo(a, a->sa_len, host, sizeof(host), NULL, 0, NI_NUMERICHOST) == 0)
                        [local addObject:@{@"interface": @(it->ifa_name), @"ip": @(host)}];
                }
                freeifaddrs(list);
            }
            report(diagnosticJSON(@{
                @"defaultPathTypes": types, @"status": @(nw_path_get_status(path)),
                @"expensive": @(nw_path_is_expensive(path)),
                @"constrained": @(nw_path_is_constrained(path)),
                @"localAddresses": status == 0 ? local : NSNull.null
            }));
        }
    });
    nw_path_monitor_start(monitor);
    dispatch_block_t stop = ^{
        // Cancellation alone doesn't drain already queued path callbacks.
        dispatch_sync(queue, ^{ stopped = YES; });
        nw_path_monitor_cancel(monitor);
    };
    return (__bridge_retained void *)stop;
}

void maka_log_cancel(void *retained) {
    dispatch_block_t stop = (__bridge_transfer dispatch_block_t)retained;
    stop();
}
