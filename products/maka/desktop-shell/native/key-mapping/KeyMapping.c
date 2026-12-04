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

#include "KeyMapping.h"

#include <ApplicationServices/ApplicationServices.h>
#include <Carbon/Carbon.h>
#include <time.h>
#include <stdbool.h>
#include <string.h>

enum { KEY_COUNT = 128, CHORD_COUNT = 16, MAX_RULES = 64 };

// Index zero means pass through. A held key owns its prepared key-up until
// physical release or teardown, independent of subsequent rule edits.
static uint8_t chord_index[KEY_COUNT][CHORD_COUNT];
static MKRule rules[MAX_RULES];
static CGEventRef releases[KEY_COUNT];
static CFMachPortRef tap;
static CFRunLoopTimerRef watchdog;
static MKStatus stopped = MK_INACTIVE;

static bool supported(uint16_t key) {
    switch (key) {
        case kVK_ANSI_A: case kVK_ANSI_B: case kVK_ANSI_C: case kVK_ANSI_D:
        case kVK_ANSI_E: case kVK_ANSI_F: case kVK_ANSI_G: case kVK_ANSI_H:
        case kVK_ANSI_I: case kVK_ANSI_J: case kVK_ANSI_K: case kVK_ANSI_L:
        case kVK_ANSI_M: case kVK_ANSI_N: case kVK_ANSI_O: case kVK_ANSI_P:
        case kVK_ANSI_Q: case kVK_ANSI_R: case kVK_ANSI_S: case kVK_ANSI_T:
        case kVK_ANSI_U: case kVK_ANSI_V: case kVK_ANSI_W: case kVK_ANSI_X:
        case kVK_ANSI_Y: case kVK_ANSI_Z: case kVK_ANSI_0: case kVK_ANSI_1:
        case kVK_ANSI_2: case kVK_ANSI_3: case kVK_ANSI_4: case kVK_ANSI_5:
        case kVK_ANSI_6: case kVK_ANSI_7: case kVK_ANSI_8: case kVK_ANSI_9:
        case kVK_Return: case kVK_Delete: case kVK_Escape: case kVK_Tab:
        case kVK_Space: case kVK_LeftArrow: case kVK_RightArrow:
        case kVK_UpArrow: case kVK_DownArrow:
            return true;
        default:
            return false;
    }
}

static const CGEventFlags modifier_flags[] = {
    kCGEventFlagMaskShift, kCGEventFlagMaskControl,
    kCGEventFlagMaskAlternate, kCGEventFlagMaskCommand
};

static uint8_t modifiers(CGEventFlags flags) {
    uint8_t result = 0;
    for (unsigned i = 0; i < 4; ++i) {
        if (flags & modifier_flags[i]) result |= 1u << i;
    }
    return result;
}

static CGEventRef mapped_down(CGEventRef input, const MKRule *rule) {
    CGEventRef down = CGEventCreateKeyboardEvent(NULL, rule->to_key, true);
    if (!down) return input;
    CGEventRef up = CGEventCreateKeyboardEvent(NULL, rule->to_key, false);
    if (!up) {
        CFRelease(down);
        return input;
    }
    CGEventFlags flags = CGEventGetFlags(input) & kCGEventFlagMaskAlphaShift;
    for (unsigned i = 0; i < 4; ++i) {
        if (rule->to_modifiers & (1u << i)) flags |= modifier_flags[i];
    }
    CGEventSetTimestamp(down, CGEventGetTimestamp(input));
    CGEventSetFlags(down, flags);
    CGEventSetFlags(up, flags);
    releases[rule->from_key] = up;
    return down;
}

static CGEventRef translate(CGEventType type, CGEventRef event) {
    int64_t key = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode);
    if (key < 0 || key >= KEY_COUNT) return event;
    CGEventRef up = releases[key];
    if (type == kCGEventKeyUp) {
        releases[key] = NULL;
        if (!up) return event;
        CGEventSetTimestamp(up, CGEventGetTimestamp(event));
        return up;
    }
    if (up) {
        CGEventRef repeat = CGEventCreateCopy(up);
        if (repeat) {
            CGEventSetType(repeat, kCGEventKeyDown);
            CGEventSetIntegerValueField(repeat, kCGKeyboardEventAutorepeat, 1);
            CGEventSetTimestamp(repeat, CGEventGetTimestamp(event));
        }
        return repeat;
    }
    if (CGEventGetIntegerValueField(event, kCGKeyboardEventAutorepeat)) return event;
    uint8_t index = chord_index[key][modifiers(CGEventGetFlags(event))];
    return index ? mapped_down(event, &rules[index - 1]) : event;
}

static MKStatus readiness(void) {
    if (IsSecureEventInputEnabled()) return MK_SECURE_INPUT;
    if (!CGPreflightListenEventAccess() || !CGPreflightPostEventAccess()) {
        return MK_PERMISSION_REQUIRED;
    }
    return MK_ACTIVE;
}

static void stop(MKStatus reason) {
    if (tap) {
        CFMachPortInvalidate(tap);
        CFRelease(tap);
        tap = NULL;
    }
    if (watchdog) {
        CFRunLoopTimerInvalidate(watchdog);
        CFRelease(watchdog);
        watchdog = NULL;
    }
    for (unsigned i = 0; i < KEY_COUNT; ++i) {
        if (releases[i]) {
            CGEventSetTimestamp(releases[i], clock_gettime_nsec_np(CLOCK_UPTIME_RAW));
            CGEventPost(kCGAnnotatedSessionEventTap, releases[i]);
            CFRelease(releases[i]);
            releases[i] = NULL;
        }
    }
    stopped = reason;
}

void maka_key_mapping_deactivate(void) {
    stop(MK_INACTIVE);
}

MKStatus maka_key_mapping_status(void) {
    MKStatus ready = readiness();
    if (tap && ready != MK_ACTIVE) stop(ready);
    if (ready != MK_ACTIVE) return ready;
    if (tap) return MK_ACTIVE;
    return stopped == MK_UNAVAILABLE ? MK_UNAVAILABLE : MK_INACTIVE;
}

static void check_access(CFRunLoopTimerRef timer, void *context) {
    (void)timer;
    (void)context;
    maka_key_mapping_status();
}

static CGEventRef handle(CGEventTapProxy proxy, CGEventType type,
                         CGEventRef event, void *context) {
    (void)proxy;
    (void)context;
    if (type == kCGEventTapDisabledByTimeout || type == kCGEventTapDisabledByUserInput) {
        stop(MK_UNAVAILABLE);
        return event;
    }
    if (IsSecureEventInputEnabled()) {
        stop(MK_SECURE_INPUT);
        return event;
    }
    return translate(type, event);
}

static bool start(void) {
    CGEventMask mask = CGEventMaskBit(kCGEventKeyDown) | CGEventMaskBit(kCGEventKeyUp);
    tap = CGEventTapCreate(kCGSessionEventTap, kCGHeadInsertEventTap,
                           kCGEventTapOptionDefault, mask, handle, NULL);
    if (!tap) return false;
    CFRunLoopSourceRef source = CFMachPortCreateRunLoopSource(NULL, tap, 0);
    if (!source) return false;
    CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
    CFRelease(source);
    // Secure Input can withhold key-up events entirely. Check even when idle.
    watchdog = CFRunLoopTimerCreate(NULL, CFAbsoluteTimeGetCurrent() + 0.25, 0.25,
                                    0, 0, check_access, NULL);
    if (!watchdog) return false;
    CFRunLoopAddTimer(CFRunLoopGetMain(), watchdog, kCFRunLoopCommonModes);
    return true;
}

MKStatus maka_key_mapping_apply(const MKRule *input, size_t count) {
    if (!input || !count || count > MAX_RULES) return MK_INVALID_RULES;
    uint8_t index[KEY_COUNT][CHORD_COUNT] = {0};
    for (size_t i = 0; i < count; ++i) {
        MKRule rule = input[i];
        if (!supported(rule.from_key) || !supported(rule.to_key) ||
            rule.from_modifiers >= CHORD_COUNT || rule.to_modifiers >= CHORD_COUNT ||
            index[rule.from_key][rule.from_modifiers]) return MK_INVALID_RULES;
        index[rule.from_key][rule.from_modifiers] = (uint8_t)(i + 1);
    }
    MKStatus ready = readiness();
    if (ready != MK_ACTIVE) {
        stop(ready);
        return ready;
    }
    if (!tap && !start()) {
        stop(MK_UNAVAILABLE);
        return MK_UNAVAILABLE;
    }
    memcpy(rules, input, count * sizeof(*input));
    memcpy(chord_index, index, sizeof(index));
    return MK_ACTIVE;
}
