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

#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import "KeyMapping.h"

typedef void (*Emit)(const void *, uint8_t, uint16_t, uint8_t, uint8_t);
enum { Recorder, Events, Mapping, Lease };
enum { Down, Up, Modifiers, Focus, Blur, Status };
enum { Busy = MK_UNAVAILABLE + 1, Cancelled };

static NSString *label(NSString *en, NSString *simplified, NSString *traditional) {
    NSString *language = NSLocale.preferredLanguages.firstObject;
    if (![language hasPrefix:@"zh"]) return en;
    return [language containsString:@"Hant"] || [language containsString:@"TW"] ||
        [language containsString:@"HK"] ? traditional : simplified;
}

static NSString *chord(uint16_t key, uint8_t modifiers) {
    static NSString *const names[128] = {
        [kVK_ANSI_A] = @"A",
        [kVK_ANSI_B] = @"B",
        [kVK_ANSI_C] = @"C",
        [kVK_ANSI_D] = @"D",
        [kVK_ANSI_E] = @"E",
        [kVK_ANSI_F] = @"F",
        [kVK_ANSI_G] = @"G",
        [kVK_ANSI_H] = @"H",
        [kVK_ANSI_I] = @"I",
        [kVK_ANSI_J] = @"J",
        [kVK_ANSI_K] = @"K",
        [kVK_ANSI_L] = @"L",
        [kVK_ANSI_M] = @"M",
        [kVK_ANSI_N] = @"N",
        [kVK_ANSI_O] = @"O",
        [kVK_ANSI_P] = @"P",
        [kVK_ANSI_Q] = @"Q",
        [kVK_ANSI_R] = @"R",
        [kVK_ANSI_S] = @"S",
        [kVK_ANSI_T] = @"T",
        [kVK_ANSI_U] = @"U",
        [kVK_ANSI_V] = @"V",
        [kVK_ANSI_W] = @"W",
        [kVK_ANSI_X] = @"X",
        [kVK_ANSI_Y] = @"Y",
        [kVK_ANSI_Z] = @"Z",
        [kVK_ANSI_0] = @"0",
        [kVK_ANSI_1] = @"1",
        [kVK_ANSI_2] = @"2",
        [kVK_ANSI_3] = @"3",
        [kVK_ANSI_4] = @"4",
        [kVK_ANSI_5] = @"5",
        [kVK_ANSI_6] = @"6",
        [kVK_ANSI_7] = @"7",
        [kVK_ANSI_8] = @"8",
        [kVK_ANSI_9] = @"9",
        [kVK_Return] = @"↩", [kVK_Space] = @"Space", [kVK_Escape] = @"Esc",
        [kVK_Delete] = @"⌫", [kVK_Tab] = @"⇥", [kVK_UpArrow] = @"↑",
        [kVK_DownArrow] = @"↓", [kVK_LeftArrow] = @"←", [kVK_RightArrow] = @"→"
    };
    if (key >= 128 || !names[key] || modifiers > 15) return nil;
    return [NSString stringWithFormat:@"%@%@%@%@%@", modifiers & MK_CONTROL ? @"⌃" : @"",
        modifiers & MK_OPTION ? @"⌥" : @"", modifiers & MK_SHIFT ? @"⇧" : @"",
        modifiers & MK_COMMAND ? @"⌘" : @"", names[key]];
}

@interface MKKeyboardButton : NSButton
@property(copy) NSUUID *token;
@property NSUInteger generation;
- (MKKeyboardButton *)lease;
@property uint8_t kind;
@property const void *context;
@property Emit emit;
@property BOOL armed;
@property(copy) NSData *rules;
@property(strong) NSAlert *confirmation;
- (void)disarm;
- (void)revoke;
- (void)updateTitle;
- (void)press;
@end

static __weak MKKeyboardButton *owner;
static NSMutableDictionary<NSUUID *, MKKeyboardButton *> *leases;

@implementation MKKeyboardButton
- (MKKeyboardButton *)lease { return self.token ? leases[self.token] : nil; }
- (void)updateTitle {
    if (self.kind == Mapping) {
        self.title = owner && owner == self.lease ? label(@"Disable remapping", @"停用键位映射", @"停用鍵位映射") :
            label(@"Review key mappings…", @"查看键位映射…", @"檢視鍵位映射…");
    } else if (self.kind == Recorder) {
        self.title = self.armed ? label(@"Press a key", @"请按键", @"請按鍵") :
            label(@"Record shortcut", @"录入快捷键", @"錄入快速鍵");
    } else {
        self.title = self.armed ? label(@"Listening · Esc to stop", @"监听中 · Esc 停止", @"監聽中 · Esc 停止") :
            label(@"Inspect key events", @"查看按键事件", @"檢視按鍵事件");
    }
}
- (void)report:(uint16_t)status {
    if (self.emit) self.emit(self.context, Status, status, 0, 0);
}
- (void)disarm {
    if (!self.armed) return;
    self.armed = NO;
    [self updateTitle];
    if (self.emit) self.emit(self.context, Blur, 0, 0, 0);
}
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)resignFirstResponder {
    [self disarm];
    return [super resignFirstResponder];
}
- (void)windowResigned:(NSNotification *)notification { [self disarm]; }
- (void)viewWillMoveToWindow:(NSWindow *)window {
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    [center removeObserver:self name:NSWindowDidResignKeyNotification object:self.window];
    if (window != self.window) {
        [self disarm];
        if (self.kind != Lease) [self revoke];
    }
    if (window) [center addObserver:self selector:@selector(windowResigned:) name:NSWindowDidResignKeyNotification object:window];
    [super viewWillMoveToWindow:window];
}
- (void)revoke {
    self.generation++;
    NSWindow *sheet = self.confirmation.window;
    self.confirmation = nil;
    [sheet.sheetParent endSheet:sheet returnCode:NSModalResponseCancel];
    if (owner == self) {
        maka_key_mapping_deactivate();
        owner = nil;
        [self updateTitle];
    }
}
- (void)review {
    MKKeyboardButton *lease = self.lease;
    if (!lease) { [self report:MK_UNAVAILABLE]; return; }
    if (owner == lease) {
        [lease revoke];
        [lease report:MK_INACTIVE];
        [self updateTitle];
        [self report:MK_INACTIVE];
        return;
    }
    if (owner) { [self report:Busy]; return; }
    if (self.confirmation || self.window.attachedSheet) return;
    NSData *snapshot = self.rules;
    NSUInteger generation = lease.generation;
    if (![lease.rules isEqualToData:snapshot]) { [self report:MK_INVALID_RULES]; return; }
    size_t count = snapshot.length / sizeof(MKRule);
    if (!count) { [self report:MK_INVALID_RULES]; return; }
    const MKRule *rules = snapshot.bytes;
    NSMutableArray<NSString *> *lines = [NSMutableArray arrayWithCapacity:count];
    for (size_t i = 0; i < count; ++i) {
        NSString *from = chord(rules[i].from_key, rules[i].from_modifiers);
        NSString *to = chord(rules[i].to_key, rules[i].to_modifiers);
        if (!from || !to) { [self report:MK_INVALID_RULES]; return; }
        [lines addObject:[NSString stringWithFormat:@"%@    →    %@", from, to]];
    }
    NSAlert *alert = [NSAlert new];
    alert.messageText = label(@"Remap these keys in all apps?", @"在所有应用中映射这些按键？", @"在所有 App 中映射這些按鍵？");
    alert.informativeText = label(@"Keys are shown by their physical US keyboard positions.", @"按键按美式键盘的物理位置显示。", @"按鍵按美式鍵盤的實體位置顯示。");
    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 0, 320, MIN(count, 10) * 22 + 8)];
    NSTextView *list = [[NSTextView alloc] initWithFrame:NSMakeRect(0, 0, 300, count * 22 + 8)];
    list.string = [lines componentsJoinedByString:@"\n"];
    list.editable = NO;
    scroll.documentView = list;
    scroll.hasVerticalScroller = YES;
    alert.accessoryView = scroll;
    [alert addButtonWithTitle:label(@"Cancel", @"取消", @"取消")];
    [alert addButtonWithTitle:label(@"Enable remapping", @"启用键位映射", @"啟用鍵位映射")];
    self.confirmation = alert;
    __weak MKKeyboardButton *weakSelf = self;
    [alert beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse response) {
        MKKeyboardButton *button = weakSelf;
        if (!button || button.confirmation != alert) return;
        button.confirmation = nil;
        if (response != NSAlertSecondButtonReturn || !button.window || !button.emit) {
            [button report:Cancelled];
            return;
        }
        uint16_t status = [button applyReviewed:snapshot lease:lease generation:generation];
        [button updateTitle];
        [button report:status];
    }];
}
- (uint16_t)applyReviewed:(NSData *)snapshot lease:(MKKeyboardButton *)lease generation:(NSUInteger)generation {
    if (!self.emit || !lease || self.lease != lease || generation != lease.generation ||
        ![lease.rules isEqualToData:snapshot]) return Cancelled;
    if (owner) return Busy;
    MKStatus status = maka_key_mapping_apply(snapshot.bytes, snapshot.length / sizeof(MKRule));
    if (status == MK_ACTIVE) owner = lease;
    [lease report:status];
    return status;
}
- (void)press {
    if (self.kind == Lease || !self.emit || !self.window.isKeyWindow) return;
    if (self.kind == Mapping) { [self review]; return; }
    if (self.armed) { [self disarm]; return; }
    if (![self.window makeFirstResponder:self]) return;
    self.armed = YES;
    [self updateTitle];
    self.emit(self.context, Focus, 0, 0, 0);
}
- (BOOL)capture:(NSEvent *)event phase:(uint8_t)phase {
    if (!self.armed || !self.emit || !self.window.isKeyWindow || self.window.firstResponder != self) return NO;
    NSEventModifierFlags flags = event.modifierFlags;
    uint8_t modifiers = (flags & NSEventModifierFlagShift ? MK_SHIFT : 0) |
        (flags & NSEventModifierFlagControl ? MK_CONTROL : 0) |
        (flags & NSEventModifierFlagOption ? MK_OPTION : 0) |
        (flags & NSEventModifierFlagCommand ? MK_COMMAND : 0);
    if (self.kind == Events && phase == Down && event.keyCode == kVK_Escape && !modifiers) {
        [self disarm];
    } else if (self.kind == Events || phase == Down) {
        self.emit(self.context, phase, event.keyCode, modifiers, phase == Down && event.isARepeat);
        if (self.kind == Recorder) [self disarm];
    }
    return YES;
}
- (BOOL)performKeyEquivalent:(NSEvent *)event {
    if (event.type == NSEventTypeKeyDown && [self capture:event phase:Down]) return YES;
    return [super performKeyEquivalent:event];
}
- (void)keyDown:(NSEvent *)event { if (![self capture:event phase:Down]) [super keyDown:event]; }
- (void)keyUp:(NSEvent *)event { if (![self capture:event phase:Up]) [super keyUp:event]; }
- (void)flagsChanged:(NSEvent *)event { if (![self capture:event phase:Modifiers]) [super flagsChanged:event]; }
@end

void *mk_control_new(uint8_t kind, const void *context, Emit emit, const uint8_t *leaseToken) {
    MKKeyboardButton *button = [MKKeyboardButton new];
    button.kind = kind;
    if (kind == Lease) {
        if (!leases) leases = [NSMutableDictionary dictionary];
        button.token = [[NSUUID alloc] initWithUUIDBytes:leaseToken];
        leases[button.token] = button;
        button.enabled = NO;
        button.hidden = YES;
    }
    button.context = context;
    button.emit = emit;
    button.bezelStyle = NSBezelStyleRounded;
    button.target = button;
    button.action = @selector(press);
    [button updateTitle];
    return (__bridge_retained void *)button;
}

void mk_control_status(MKKeyboardButton *button) {
    if (!button.lease) { [button report:MK_UNAVAILABLE]; return; }
    if (owner == button.lease) {
        MKStatus status = maka_key_mapping_status();
        if (status != MK_ACTIVE) owner = nil;
        [button updateTitle];
        [button report:status];
    } else {
        [button report:owner ? Busy : MK_INACTIVE];
    }
}
void mk_control_bind(MKKeyboardButton *button, const uint8_t *token) {
    [button revoke];
    button.token = token ? [[NSUUID alloc] initWithUUIDBytes:token] : nil;
    [button updateTitle];
    mk_control_status(button);
}
void mk_control_deactivate(MKKeyboardButton *button) {
    [button revoke];
    if (button.lease != button) {
        [button.lease revoke];
        [button.lease report:MK_INACTIVE];
    }
    mk_control_status(button);
}
void mk_control_rules(MKKeyboardButton *button, const MKRule *rules, size_t count) {
    NSData *next = [NSData dataWithBytes:rules length:count * sizeof(MKRule)];
    if ([button.rules isEqualToData:next]) return;
    [button revoke];
    button.rules = next;
    if (!count) [button report:MK_INVALID_RULES]; else mk_control_status(button);
}
void mk_control_unmount(MKKeyboardButton *button) {
    button.emit = NULL;
    [button disarm];
    [button revoke];
    if (button.kind == Lease) [leases removeObjectForKey:button.token];
}
