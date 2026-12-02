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

#include <ApplicationServices/ApplicationServices.h>
#include <Carbon/Carbon.h>
#include <assert.h>
#include <stdbool.h>

static bool listen_access, post_access, secure;
static unsigned release_count;
static CGEventRef (*receive)(CGEventTapProxy, CGEventType, CGEventRef, void *);

static CFMachPortRef local_port(CGEventTapCallBack callback) {
    receive = callback;
    return CFMachPortCreate(NULL, NULL, NULL, NULL);
}

static void collect_release(CGEventTapLocation location, CGEventRef event) {
    assert(location == kCGAnnotatedSessionEventTap);
    assert(CGEventGetType(event) == kCGEventKeyUp);
    assert(CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode) == kVK_ANSI_C);
    ++release_count;
}

// Exercise the production lifecycle using a local Mach port and in-memory events.
#define CGEventTapCreate(location, placement, options, mask, callback, context)     ((void)(mask), local_port(callback))
#define CGEventPost collect_release
#define CGPreflightListenEventAccess() listen_access
#define CGPreflightPostEventAccess() post_access
#define IsSecureEventInputEnabled() secure
#include "../KeyMapping.c"

static void stroke(CGKeyCode input, CGEventType type, CGEventFlags flags, bool repeat,
                   CGKeyCode expected_key, CGEventFlags expected_flags) {
    CGEventRef event = CGEventCreateKeyboardEvent(NULL, input, type == kCGEventKeyDown);
    assert(event);
    CGEventSetFlags(event, flags);
    CGEventSetIntegerValueField(event, kCGKeyboardEventAutorepeat, repeat);
    CGEventRef result = receive(NULL, type, event, NULL);
    assert(result && CGEventGetType(result) == type);
    assert(CGEventGetIntegerValueField(result, kCGKeyboardEventKeycode) == expected_key);
    assert(CGEventGetFlags(result) == expected_flags);
    assert(CGEventGetIntegerValueField(result, kCGKeyboardEventAutorepeat) == repeat);
    if (result != event) CFRelease(result);
    CFRelease(event);
}

int main(void) {
    const MKRule copy = {kVK_ANSI_A, kVK_ANSI_C, MK_OPTION, MK_COMMAND};
    const MKRule paste = {kVK_ANSI_A, kVK_ANSI_V, MK_OPTION, MK_COMMAND};
    const CGEventFlags option = kCGEventFlagMaskAlternate;
    const CGEventFlags command = kCGEventFlagMaskCommand;
    post_access = true;
    assert(maka_key_mapping_apply(&copy, 1) == MK_PERMISSION_REQUIRED);
    listen_access = true;
    secure = true;
    assert(maka_key_mapping_apply(&copy, 1) == MK_SECURE_INPUT);
    secure = false;
    assert(maka_key_mapping_apply(&copy, 1) == MK_ACTIVE);
    assert(maka_key_mapping_apply((MKRule[]){copy, paste}, 2) == MK_INVALID_RULES);
    assert(maka_key_mapping_apply(&(MKRule){kVK_Command, kVK_ANSI_C, 0, 0}, 1) == MK_INVALID_RULES);
    assert(maka_key_mapping_apply(&(MKRule){0, 0, 0, 16}, 1) == MK_INVALID_RULES);
    assert(maka_key_mapping_apply(&copy, 65) == MK_INVALID_RULES);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option | command, false, kVK_ANSI_A, option | command);
    stroke(kVK_ANSI_A, kCGEventKeyUp, option, false, kVK_ANSI_A, option);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, true, kVK_ANSI_A, option);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_C, command);
    assert(maka_key_mapping_apply(&paste, 1) == MK_ACTIVE);
    stroke(kVK_ANSI_A, kCGEventKeyDown, 0, true, kVK_ANSI_C, command);
    stroke(kVK_ANSI_A, kCGEventKeyUp, 0, false, kVK_ANSI_C, command);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_V, command);
    stroke(kVK_ANSI_A, kCGEventKeyUp, option, false, kVK_ANSI_V, command);

    assert(maka_key_mapping_apply(&copy, 1) == MK_ACTIVE);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_C, command);
    secure = true;
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_A, option);
    assert(release_count == 1 && maka_key_mapping_status() == MK_SECURE_INPUT);
    secure = false;
    assert(maka_key_mapping_status() == MK_INACTIVE);

    assert(maka_key_mapping_apply(&copy, 1) == MK_ACTIVE);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_C, command);
    post_access = false;
    check_access(NULL, NULL);
    assert(release_count == 2 && maka_key_mapping_status() == MK_PERMISSION_REQUIRED);
    post_access = true;
    assert(maka_key_mapping_apply(&copy, 1) == MK_ACTIVE);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_C, command);
    receive(NULL, kCGEventTapDisabledByTimeout, NULL, NULL);
    assert(release_count == 3 && maka_key_mapping_status() == MK_UNAVAILABLE);
    assert(maka_key_mapping_apply(&copy, 1) == MK_ACTIVE);
    stroke(kVK_ANSI_A, kCGEventKeyDown, option, false, kVK_ANSI_C, command);
    maka_key_mapping_deactivate();
    maka_key_mapping_deactivate();
    assert(release_count == 4 && maka_key_mapping_status() == MK_INACTIVE);
    return 0;
}
