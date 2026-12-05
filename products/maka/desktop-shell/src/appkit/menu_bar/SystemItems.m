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
#import <ApplicationServices/ApplicationServices.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

static id attribute(AXUIElementRef element, CFStringRef name) {
  CFTypeRef value = NULL;
  if (AXUIElementCopyAttributeValue(element, name, &value) != kAXErrorSuccess)
    return nil;
  return CFBridgingRelease(value);
}
@interface MBExternal : NSObject
@property(copy) NSString *key, *label;
@property(strong) id element;
@property(strong) NSImage *thumbnail;
@property CGRect frame;
@property BOOL pressable, locked, ambiguous;
@end
@implementation MBExternal
@end
static CGRect itemFrame(AXUIElementRef el) {
  id pos = attribute(el, kAXPositionAttribute),
     size = attribute(el, kAXSizeAttribute);
  CGRect rect = CGRectZero;
  if (!pos || !size ||
      CFGetTypeID((__bridge CFTypeRef)pos) != AXValueGetTypeID() ||
      CFGetTypeID((__bridge CFTypeRef)size) != AXValueGetTypeID())
    return rect;
  AXValueGetValue((__bridge AXValueRef)pos, kAXValueCGPointType, &rect.origin);
  AXValueGetValue((__bridge AXValueRef)size, kAXValueCGSizeType, &rect.size);
  return rect;
}
static BOOL onScreen(CGRect r) {
  CGPoint center = CGPointMake(CGRectGetMidX(r), CGRectGetMidY(r));
  for (NSScreen *screen in NSScreen.screens) {
    CGDirectDisplayID display =
        [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
    if (CGRectContainsPoint(CGDisplayBounds(display), center) &&
        r.size.width > 0 && r.size.width < 300 && r.size.height > 0 &&
        r.size.height <= 64)
      return YES;
  }
  return NO;
}
static NSArray<MBExternal *> *inventory(void) {
  NSMutableArray *items = [NSMutableArray array];
  NSMutableDictionary *seen = [NSMutableDictionary dictionary];
  for (NSRunningApplication *app in NSWorkspace.sharedWorkspace
           .runningApplications) {
    NSString *bundle = app.bundleIdentifier;
    if (!bundle || app.terminated)
      continue;
    AXUIElementRef owner = AXUIElementCreateApplication(app.processIdentifier);
    AXUIElementSetMessagingTimeout(owner, 0.12);
    id bar = attribute(owner, kAXExtrasMenuBarAttribute);
    CFRelease(owner);
    if (!bar)
      continue;
    NSArray *children =
        attribute((__bridge AXUIElementRef)bar, kAXChildrenAttribute);
    for (id child in children) {
      AXUIElementRef el = (__bridge AXUIElementRef)child;
      AXUIElementSetMessagingTimeout(el, 0.12);
      if (![attribute(el, kAXRoleAttribute) isEqual:@"AXMenuBarItem"])
        continue;
      NSString *ident = attribute(el, kAXIdentifierAttribute);
      NSString *title = attribute(el, kAXTitleAttribute);
      NSString *desc = attribute(el, kAXDescriptionAttribute);
      BOOL own =
          app.processIdentifier == NSProcessInfo.processInfo.processIdentifier;
      if (own && [ident isEqual:@"Maka.MenuBar.Deck"])
        continue;
      if (own && !ident.length && [desc isEqual:@"Maka"])
        ident = @"Maka.Tray";
      NSString *stable =
          ident.length ? ident : (children.count == 1 ? @"single" : title);
      MBExternal *item = [MBExternal new];
      item.element = child;
      item.key = stable.length
                     ? [NSString stringWithFormat:@"%@/%@", bundle, stable]
                     : nil;
      item.ambiguous = !item.key;
      if (item.key && seen[item.key]) {
        ((MBExternal *)seen[item.key]).ambiguous = YES;
        item.ambiguous = YES;
      }
      if (item.key)
        seen[item.key] = item;
      item.label=[NSString stringWithFormat:@"%@%@%@",app.localizedName ?: bundle, (title.length||ident.length||desc.length)?@" · ":@"",title.length?title:ident.length?ident:desc ?: @""];
      item.frame = itemFrame(el);
      CFArrayRef actions = NULL;
      if (AXUIElementCopyActionNames(el, &actions) == kAXErrorSuccess)
        item.pressable = [CFBridgingRelease(actions)
            containsObject:(__bridge NSString *)kAXPressAction];
      NSString *token = [ident lowercaseString];
      item.locked = [bundle isEqual:@"com.apple.controlcenter"] &&
                    ([token containsString:@"clock"] ||
                     [token isEqual:@"com.apple.menuextra.controlcenter"]);
      [items addObject:item];
    }
  }
  return [items sortedArrayUsingComparator:^NSComparisonResult(MBExternal *a,
                                                               MBExternal *b) {
    return [@(CGRectGetMidX(a.frame)) compare:@(CGRectGetMidX(b.frame))];
  }];
}
static BOOL matchesPoint(MBExternal *item, CGPoint point) {
  AXUIElementRef system = AXUIElementCreateSystemWide(), hit = NULL;
  AXError err =
      AXUIElementCopyElementAtPosition(system, point.x, point.y, &hit);
  CFRelease(system);
  if (err != kAXErrorSuccess || !hit)
    return NO;
  BOOL matches = CFEqual(hit, (__bridge AXUIElementRef)item.element);
  CFRelease(hit);
  return matches;
}
static BOOL commandMove(MBExternal *source, MBExternal *target) {
  if (!CGPreflightPostEventAccess() || !source || !target || source.locked ||
      source.ambiguous || target.ambiguous)
    return NO;
  CGRect a = itemFrame((__bridge AXUIElementRef)source.element),
         b = itemFrame((__bridge AXUIElementRef)target.element);
  if (!onScreen(a) || !onScreen(b) ||
      fabs(CGRectGetMidY(a) - CGRectGetMidY(b)) > 5)
    return NO;
  CGPoint from = CGPointMake(CGRectGetMidX(a), CGRectGetMidY(a)),
          to = CGPointMake(from.x < b.origin.x ? CGRectGetMaxX(b) - 2
                                               : b.origin.x + 2,
                           CGRectGetMidY(b));
  if (!matchesPoint(source, from) || !matchesPoint(target, to))
    return NO;
  CGEventSourceRef events = CGEventSourceCreate(kCGEventSourceStatePrivate);
  for (int i = 0; i <= 13; i++) {
    double t = MIN(i, 12) / 12.;
    CGPoint p =
        CGPointMake(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
    CGEventType type =
        i == 0 ? kCGEventLeftMouseDown
               : (i == 13 ? kCGEventLeftMouseUp : kCGEventLeftMouseDragged);
    CGEventRef e = CGEventCreateMouseEvent(events, type, p, kCGMouseButtonLeft);
    CGEventSetFlags(e, kCGEventFlagMaskCommand);
    CGEventPost(kCGHIDEventTap, e);
    CFRelease(e);
    [NSThread sleepForTimeInterval:.024];
  }
  CFRelease(events);
  return YES;
}

static MBExternal *resolve(NSArray<MBExternal *> *items, NSString *key) {
  if (!key)
    return nil;
  for (MBExternal *item in items)
    if (!item.ambiguous && [item.key isEqual:key])
      return item;
  return nil;
}
// Record only identifiable visible neighbours, before inserting the boundary.
static NSArray<NSString *> *visibleOrder(NSArray<MBExternal *> *items) {
  NSMutableArray *order = [NSMutableArray array];
  for (MBExternal *item in items)
    if (item.key && !item.ambiguous && onScreen(item.frame))
      [order addObject:item.key];
  return order;
}
static BOOL restoreMemberOrder(NSArray<NSString *> *order,
                               NSArray<NSString *> *members,
                               NSArray * (^snapshot)(void)) {
  BOOL complete = YES;
  for (NSString *key in order) {
    if (![members containsObject:key])
      continue;
    NSArray *items = snapshot();
    MBExternal *source = resolve(items, key), *destination = nil;
    if (!source || !onScreen(source.frame)) {
      complete = NO;
      continue;
    }
    // Correct crossings using only this member as the dragged item.
    BOOL before = YES;
    for (NSString *otherKey in order) {
      if ([otherKey isEqual:key]) {
        before = NO;
        continue;
      }
      MBExternal *other = resolve(items, otherKey);
      if (!other || !onScreen(other.frame))
        continue;
      if (before && other.frame.origin.x > source.frame.origin.x &&
          (!destination || other.frame.origin.x > destination.frame.origin.x))
        destination = other;
      if (!before && !destination &&
          other.frame.origin.x < source.frame.origin.x) {
        destination = other;
        break;
      }
    }
    if (destination) {
      if (!commandMove(source, destination))
        complete = NO;
      else
        [NSThread sleepForTimeInterval:.32];
    }
  }
  NSArray *actual = visibleOrder(snapshot());
  for (NSString *key in members) {
    NSUInteger i = [actual indexOfObject:key], j = [order indexOfObject:key];
    if (i == NSNotFound || j == NSNotFound) {
      complete = NO;
      continue;
    }
    for (NSString *other in order) {
      NSUInteger k = [actual indexOfObject:other];
      if (k != NSNotFound && (k < i) != ([order indexOfObject:other] < j))
        complete = NO;
    }
  }
  return complete;
}
static NSString *const DeckKeys = @"Maka.MenuBar.Deck.members.v1";
static NSString *const DeckCurrent = @"Maka.MenuBar.Deck.current.v1";
static NSString *const LastOrder = @"Maka.MenuBar.order.v1";
static NSString *const ItemPasteboard = @"org.apache.maka.menu-bar-item";
@class MBSystemItems;
@interface MBDeckFace : NSView
@property(weak) MBSystemItems *owner;
@property CGFloat accumulated;
@property NSPoint down;
@property BOOL stepped;
@property NSTimeInterval lastStep;
@end
@interface MBDeckDrop : NSButton
@property(weak) MBSystemItems *owner;
@end
@interface MBIconLane : NSView <NSDraggingSource>
@property(weak) MBSystemItems *owner;
@property BOOL deckLane;
@property(nonatomic, copy) NSArray<MBExternal *> *rows;
@property NSInteger insertion;
@end
@interface MBSystemItems
    : NSObject <NSTableViewDataSource, NSTableViewDelegate, NSWindowDelegate>
@property(strong) NSPanel *panel;
@property(strong) NSTableView *table;
@property(strong) MBIconLane *systemLane, *deckLane;
@property(strong) NSMutableDictionary<NSString *, NSImage *> *icons;
@property NSUInteger captureGeneration;
- (void)move:(NSString *)key to:(NSString *)target;
- (void)dropIcon:(NSString *)key
            from:(MBIconLane *)source
            into:(MBIconLane *)destination
              at:(NSInteger)slot;
- (void)rebuildLanes;

@property(strong) NSTextField *notice;
@property(copy) NSArray<MBExternal *> *items;
@property(strong) NSMutableArray<NSString *> *members;
@property(copy) NSString *current;
@property(strong) NSStatusItem *deck, *boundary;
@property BOOL packed;
@property(copy) NSArray<NSString *> *beforePack, *packedMembers;
@property NSUInteger handoff;
@property BOOL enabled, scanning, english;
- (void)step:(NSInteger)delta;
- (void)activateMember;
- (BOOL)acceptMember:(id<NSDraggingInfo>)drag;
@end
@implementation MBDeckDrop
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)drag {
  return drag.draggingSource == self.owner.table ? NSDragOperationCopy
                                                 : NSDragOperationNone;
}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)drag {
  return [self.owner acceptMember:drag];
}
@end
@implementation MBDeckFace
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)drag {
  return drag.draggingSource == self.owner.table ? NSDragOperationCopy
                                                 : NSDragOperationNone;
}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)drag {
  return [self.owner acceptMember:drag];
}
- (void)mouseDown:(NSEvent *)event {
  self.down = event.locationInWindow;
  self.stepped = NO;
}
- (void)mouseDragged:(NSEvent *)event {
  CGFloat dx = event.locationInWindow.x - self.down.x;
  if (!self.stepped && fabs(dx) >= 10) {
    self.stepped = YES;
    [self.owner step:dx < 0 ? 1 : -1];
  }
}
- (void)mouseUp:(NSEvent *)event {
  if (!self.stepped)
    [self.owner activateMember];
}
- (BOOL)acceptsFirstResponder {
  return YES;
}
- (void)keyDown:(NSEvent *)event {
  if (event.keyCode == 123 || event.keyCode == 124)
    [self.owner step:event.keyCode == 124 ? 1 : -1];
  else if (event.keyCode == 36 || event.keyCode == 49)
    [self.owner activateMember];
  else
    [super keyDown:event];
}
- (void)scrollWheel:(NSEvent *)event {
  if (event.momentumPhase != NSEventPhaseNone)
    return;
  if (event.phase == NSEventPhaseBegan) {
    self.stepped = NO;
    self.accumulated = 0;
  }
  if (event.phase != NSEventPhaseNone && self.stepped)
    return;
  self.accumulated += fabs(event.scrollingDeltaX) > fabs(event.scrollingDeltaY)
                          ? event.scrollingDeltaX
                          : event.scrollingDeltaY;
  if (fabs(self.accumulated) >= (event.hasPreciseScrollingDeltas ? 8 : 1) &&
      event.timestamp - self.lastStep > .25) {
    [self.owner step:self.accumulated > 0 ? 1 : -1];
    self.lastStep = event.timestamp;
    self.stepped = YES;
    self.accumulated = 0;
  }
}
- (void)swipeWithEvent:(NSEvent *)event {
  if (event.deltaX)
    [self.owner step:event.deltaX > 0 ? 1 : -1];
}
@end
static const CGFloat tileWidth = 44;
@implementation MBIconLane
- (instancetype)initWithFrame:(NSRect)frame {
  if ((self = [super initWithFrame:frame])) {
    self.insertion = -1;
    [self registerForDraggedTypes:@[ ItemPasteboard ]];
  }
  return self;
}
- (void)setRows:(NSArray *)rows {
  _rows = [rows copy];
  [self removeAllToolTips];
  NSInteger i = 0;
  for (MBExternal *item in rows) {
    [self addToolTipRect:NSMakeRect(4 + tileWidth * i++, 0, tileWidth, 36)
                   owner:item.label
                userData:NULL];
  }
  self.needsDisplay = YES;
}
- (NSInteger)slot:(id<NSDraggingInfo>)info {
  CGFloat x = [self convertPoint:info.draggingLocation fromView:nil].x;
  return MAX(0, MIN((NSInteger)self.rows.count,
                    (NSInteger)floor((x - 4) / tileWidth + .5)));
}
- (BOOL)valid:(id<NSDraggingInfo>)info {
  return (info.draggingSource == self.owner.systemLane ||
          info.draggingSource == self.owner.deckLane) &&
         !self.owner.scanning;
}
- (NSDragOperation)draggingUpdated:(id<NSDraggingInfo>)info {
  if (![self valid:info])
    return NSDragOperationNone;
  self.insertion = [self slot:info];
  self.needsDisplay = YES;
  [self autoscroll:NSApp.currentEvent];
  return NSDragOperationMove;
}
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)info {
  return [self draggingUpdated:info];
}
- (void)draggingExited:(id<NSDraggingInfo>)info {
  self.insertion = -1;
  self.needsDisplay = YES;
}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)info {
  NSInteger slot = [self slot:info];
  [self draggingExited:info];
  if (![self valid:info])
    return NO;
  NSString *key = [info.draggingPasteboard stringForType:ItemPasteboard];
  [self.owner dropIcon:key from:info.draggingSource into:self at:slot];
  return YES;
}
- (NSDragOperation)draggingSession:(NSDraggingSession *)session
    sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
  return context == NSDraggingContextWithinApplication ? NSDragOperationMove
                                                       : NSDragOperationNone;
}
- (void)mouseDown:(NSEvent *)e {
  NSInteger i = floor(
      ([self convertPoint:e.locationInWindow fromView:nil].x - 4) / tileWidth);
  if (i < 0 || i >= (NSInteger)self.rows.count || self.owner.scanning)
    return;
  MBExternal *item = self.rows[i];
  if (!item.key || item.ambiguous || item.locked) {
    self.owner.notice.stringValue = [NSString
        stringWithFormat:@"%@ · %@", item.label, item.locked ? @"🔒" : @"?"];
    return;
  }
  NSPasteboardItem *payload = [NSPasteboardItem new];
  [payload setString:item.key forType:ItemPasteboard];
  NSDraggingItem *drag =
      [[NSDraggingItem alloc] initWithPasteboardWriter:payload];
  NSImage *image =
      self.owner.icons[item.key]
          ?: [NSImage imageWithSystemSymbolName:@"questionmark.square"
                       accessibilityDescription:nil];
  [drag setDraggingFrame:NSMakeRect(8 + i * tileWidth, 7, 36, 22)
                contents:image];
  [self beginDraggingSessionWithItems:@[ drag ] event:e source:self];
}
- (void)drawRect:(NSRect)dirty {
  [NSColor.controlBackgroundColor setFill];
  NSRectFill(dirty);
  NSInteger index = 0;
  for (MBExternal *item in self.rows) {
    NSRect tile = NSMakeRect(6 + index++ * tileWidth, 3, 40, 30);
    if (!NSIntersectsRect(dirty, tile))
      continue;
    NSImage *im =
        item.thumbnail ?: (item.key ? self.owner.icons[item.key] : nil);
    im = im
             ?: [NSImage imageWithSystemSymbolName:@"questionmark.square.dashed"
                          accessibilityDescription:nil];
    CGFloat ratio =
        MIN(36 / MAX(1, im.size.width), 24 / MAX(1, im.size.height));
    NSSize size = NSMakeSize(im.size.width * ratio, im.size.height * ratio);
    [im drawInRect:NSMakeRect(NSMidX(tile) - size.width / 2,
                              NSMidY(tile) - size.height / 2, size.width,
                              size.height)];
    if (item.locked || item.ambiguous) {
      [[NSImage imageWithSystemSymbolName:@"lock.fill"
                 accessibilityDescription:nil]
          drawInRect:NSMakeRect(NSMaxX(tile) - 9, 0, 9, 10)];
    }
  }
  if (self.insertion >= 0) {
    [NSColor.controlAccentColor setFill];
    NSRectFill(NSMakeRect(3 + self.insertion * tileWidth, 2, 3, 32));
  }
}
@end
@implementation MBSystemItems
- (NSArray<MBExternal *> *)snapshot {
  return inventory();
}
- (NSStatusItem *)newBoundary {
  return [NSStatusBar.systemStatusBar statusItemWithLength:18];
}
- (void)removeBoundary {
  [NSStatusBar.systemStatusBar removeStatusItem:self.boundary];
}
- (instancetype)init {
  if ((self = [super init])) {
    self.members = [[NSUserDefaults.standardUserDefaults
                       stringArrayForKey:DeckKeys] mutableCopy]
                       ?: [NSMutableArray array];
    self.current =
        [NSUserDefaults.standardUserDefaults stringForKey:DeckCurrent];
  }
  return self;
}
- (NSString *)en:(NSString *)en zh:(NSString *)zh {
  return self.english ? en : zh;
}
- (void)updateDeck {
  if (!self.enabled || !self.members.count) {
    [self unpack];
    if (self.deck) {
      [NSStatusBar.systemStatusBar removeStatusItem:self.deck];
      self.deck = nil;
    }
    return;
  }
  if (![self.members containsObject:self.current ?: @""])
    self.current = self.members.firstObject;
  if (!self.deck) {
    self.deck = [NSStatusBar.systemStatusBar
        statusItemWithLength:NSVariableStatusItemLength];
    self.deck.autosaveName = @"Maka Menu Deck";
    NSStatusBarButton *button = self.deck.button;
    [button setAccessibilityIdentifier:@"Maka.MenuBar.Deck"];
    button.target = self;
    button.action = @selector(activateMember);
    MBDeckFace *face = [[MBDeckFace alloc] initWithFrame:button.bounds];
    face.owner = self;
    [face registerForDraggedTypes:@[ ItemPasteboard ]];
    face.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [button addSubview:face];
  }
  MBExternal *item = resolve(self.items, self.current);
  NSString *label =
      item.label ?: [self.current componentsSeparatedByString:@"/"].firstObject;
  NSRange prefix = [label
      rangeOfComposedCharacterSequencesForRange:NSMakeRange(0, MIN(label.length,
                                                                   12ul))];
  self.deck.button.title =
      [NSString stringWithFormat:@"▧ %@", [label substringWithRange:prefix]];
  NSString *hint =
      [NSString stringWithFormat:@"Deck %lu/%lu · %@ · %@",
                                 (unsigned long)[self.members
                                     indexOfObject:self.current] +
                                     1,
                                 (unsigned long)self.members.count, label,
                                 [self en:@"Scroll to switch, click to open"
                                       zh:@"滚动切换，点按打开"]];
  self.deck.button.toolTip = hint;
  [self.deck.button setAccessibilityLabel:hint];
  [NSUserDefaults.standardUserDefaults setObject:self.current
                                          forKey:DeckCurrent];
}
- (void)step:(NSInteger)delta {
  NSInteger n = self.members.count;
  if (!n)
    return;
  NSInteger i = [self.members indexOfObject:self.current];
  self.current = self.members[(i + delta + n) % n];
  [self updateDeck];
}
- (void)activateMember {
  NSString *key = self.current;
  if (!key || !AXIsProcessTrusted()) {
    NSBeep();
    return;
  }
  BOOL folded = self.packed;
  if (folded) {
    self.boundary.length = 18;
    self.packed = NO;
    [self status:[self en:@"Anchor visible. Close the popup, then choose Pack "
                          @"to fold again."
                       zh:@"锚点已显示。关闭弹窗后可再次收纳。"]];
  }
  NSUInteger ticket = ++self.handoff;
  dispatch_after(
      dispatch_time(DISPATCH_TIME_NOW, (folded ? .35 : 0) * NSEC_PER_SEC),
      dispatch_get_main_queue(), ^{
        if (ticket != self.handoff || ![self.current isEqual:key] ||
            !self.enabled)
          return;
        dispatch_async(
            dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
              MBExternal *item = resolve([self snapshot], key);
              if (folded && (!item || !onScreen(item.frame))) {
                dispatch_async(dispatch_get_main_queue(), ^{
                  [self status:[self en:@"Member anchor is off screen."
                                     zh:@"成员图标仍在屏外。"]];
                });
                return;
              }

              AXError result = self.enabled && item && item.pressable
                                   ? AXUIElementPerformAction(
                                         (__bridge AXUIElementRef)item.element,
                                         kAXPressAction)
                                   : kAXErrorActionUnsupported;
              // A native tracking menu can keep AXPress waiting until
              // dismissal. Never retry a timed-out press: that would toggle
              // some applications twice.
              if (result == kAXErrorCannotComplete) {
                dispatch_async(dispatch_get_main_queue(), ^{
                  [self status:[self en:@"Press sent. The member has not "
                                        @"acknowledged it yet."
                                     zh:@"已发送点按，成员尚未返回结果。"]];
                });
                return;
              }
              if (result != kAXErrorSuccess)
                dispatch_async(dispatch_get_main_queue(), ^{
                  [self status:[self en:@"Member unavailable or did not accept "
                                        @"AXPress."
                                     zh:@"成员离线或未接受辅助功能点按。"]];
                  NSBeep();
                });
            });
      });
}
- (void)status:(NSString *)text {
  self.notice.stringValue = text;
}
- (void)windowWillClose:(NSNotification *)notification {
  self.captureGeneration++;
  self.icons = nil;
  for (MBExternal *item in self.items)
    item.thumbnail = nil;
}
- (void)windowDidBecomeKey:(NSNotification *)notification {
  [self refresh];
}
- (void)refresh {
  if (!self.enabled)
    return;
  if (!AXIsProcessTrusted()) {
    self.items = @[];
    [self.table reloadData];
    [self rebuildLanes];
    [self status:[self en:@"Open Maka Settings to enable Accessibility, then refresh."
                       zh:@"请在 Maka 设置中启用辅助功能，然后刷新。"]];
    return;
  }
  if (self.scanning)
    return;
  self.scanning = YES;
  NSString *selected = [self selected].key;
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    NSArray *snapshot = [self snapshot];
    dispatch_async(dispatch_get_main_queue(), ^{
      self.scanning = NO;
      if (!self.enabled)
        return;
      if (!AXIsProcessTrusted()) {
        [self refresh];
        return;
      }
      self.items = snapshot;
      [self.table reloadData];
      [self rebuildLanes];
      [self captureIcons];
      MBExternal *item = resolve(snapshot, selected);
      if (item)
        [self.table
                selectRowIndexes:[NSIndexSet
                                     indexSetWithIndex:[snapshot
                                                           indexOfObject:item]]
            byExtendingSelection:NO];
      if ([self.notice.stringValue
              isEqual:
                  [self en:@"Open Maka Settings to enable Accessibility, then refresh."
                        zh:@"请在 Maka 设置中启用辅助功能，然后刷新。"]])
        [self status:[self en:@"Accessibility is active."
                           zh:@"辅助功能已生效。"]];
      [self updateDeck];
    });
  });
}
- (MBExternal *)selected {
  NSInteger row = self.table.selectedRow;
  return row >= 0 && row < (NSInteger)self.items.count ? self.items[row] : nil;
}
// AppKit can dismiss only status items owned by this process. Keep foreign
// items alive in a contiguous section to the left of a separate boundary.
- (void)unpack {
  self.handoff++;
  self.packed = NO;
  if (self.boundary) {
    [self removeBoundary];
    self.boundary = nil;
  }
  NSArray *order = self.beforePack, *members = self.packedMembers;
  self.beforePack = nil;
  self.packedMembers = nil;
  if (order.count && members.count) {
    self.scanning = YES;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 350 * NSEC_PER_MSEC),
                   dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
                     BOOL restored = restoreMemberOrder(order, members, ^{
                       return [self snapshot];
                     });
                     dispatch_async(dispatch_get_main_queue(), ^{
                       self.scanning = NO;
                       [self status:restored
                                        ? [self en:@"Original order restored."
                                                zh:@"已恢复原来的顺序。"]
                                        : [self en:@"Some original positions "
                                                   @"could not be restored."
                                                zh:@"部分原位置未能恢复。"]];
                       [self refresh];
                     });
                   });
  }
}
- (void)pack:(id)sender {
  if (self.scanning)
    return;
  if (self.packed) {
    [self unpack];
    [self refresh];
    return;
  }
  if (!self.members.count || !AXIsProcessTrusted() ||
      !CGPreflightPostEventAccess()) {
    NSBeep();
    return;
  }
  if (!self.boundary)
    self.boundary = [self newBoundary];
  [self.boundary.button setAccessibilityIdentifier:@"Maka.MenuBar.Boundary"];
  self.boundary.button.title = @"│";
  NSArray *members = [self.members copy];
  NSString *boundaryKey = [NSBundle.mainBundle.bundleIdentifier
      stringByAppendingString:@"/Maka.MenuBar.Boundary"];
  self.scanning = YES;
  dispatch_after(
      dispatch_time(DISPATCH_TIME_NOW, 350 * NSEC_PER_MSEC),
      dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        BOOL ok = YES;
        NSArray *initial = [self snapshot];
        NSArray *order = visibleOrder(initial);
        for (NSString *key in members) {
          NSArray *items = [self snapshot];
          MBExternal *boundary = resolve(items, boundaryKey),
                     *member = resolve(items, key);
          if (!self.enabled || !boundary || !member || member.locked ||
              !onScreen(member.frame) || !onScreen(boundary.frame)) {
            ok = NO;
            break;
          }
          if (member.frame.origin.x < boundary.frame.origin.x)
            continue;
          if (!commandMove(member, boundary)) {
            ok = NO;
            break;
          }
          [NSThread sleepForTimeInterval:.3];
        }
        NSArray *items = [self snapshot];
        MBExternal *boundary = resolve(items, boundaryKey);
        ok = ok && boundary && onScreen(boundary.frame);
        for (NSString *key in members) {
          MBExternal *m = resolve(items, key);
          if (!m || !onScreen(m.frame) ||
              m.frame.origin.x >= boundary.frame.origin.x)
            ok = NO;
        }
        // Leave the section expanded if an unrelated visible item would vanish.
        for (MBExternal *item in items)
          if (onScreen(item.frame) &&
              item.frame.origin.x < boundary.frame.origin.x &&
              (!item.key || ![members containsObject:item.key]))
            ok = NO;
        dispatch_async(dispatch_get_main_queue(), ^{
          self.scanning = NO;
          if (!self.beforePack)
            self.beforePack = order;
          self.packedMembers = members;
          if (ok && self.enabled && [members isEqual:self.members] &&
              self.boundary) {
            self.boundary.button.title = @"";
            self.boundary.length =
                MAX(10000, 2 * NSScreen.mainScreen.frame.size.width);
            self.packed = YES;
            [self
                status:
                    [self en:@"Deck section folded. Use Expand to reveal "
                             @"originals."
                          zh:@"已收纳成员，点按「收纳 / 展开」可显示原项目。"]];
          } else {
            [self unpack];
            [self status:[self en:@"Section left expanded. Reveal members and "
                                  @"place only members left of the divider."
                               zh:@"已保持展开。请先显示所有成员，确保分隔线左"
                                  @"侧仅有成员。"]];
          }
          [self refresh];
        });
      });
}
- (void)memberOrder:(NSButton *)sender {
  NSString *key = self.selected.key;
  if (!key)
    return;
  NSUInteger i = [self.members indexOfObject:key];
  if (i == NSNotFound)
    return;
  NSInteger j = (NSInteger)i + sender.tag;
  if (j < 0 || j >= (NSInteger)self.members.count)
    return;
  [self.members exchangeObjectAtIndex:i withObjectAtIndex:j];
  [NSUserDefaults.standardUserDefaults setObject:self.members forKey:DeckKeys];
  [self updateDeck];
  [self.table reloadData];
  [self rebuildLanes];
}
- (BOOL)acceptMember:(id<NSDraggingInfo>)drag {
  if (drag.draggingSource != self.table || self.scanning)
    return NO;
  NSString *key = [drag.draggingPasteboard stringForType:ItemPasteboard];
  MBExternal *item = resolve(self.items, key);
  if (!item || !item.pressable)
    return NO;
  if (![self.members containsObject:key]) {
    [self unpack];
    [self.members addObject:key];
    [NSUserDefaults.standardUserDefaults setObject:self.members
                                            forKey:DeckKeys];
  }
  self.current = key;
  [self updateDeck];
  [self.table reloadData];
  [self rebuildLanes];
  return YES;
}
- (void)toggleMember:(id)sender {
  MBExternal *item = [self selected];
  if (!item.key || item.ambiguous || !item.pressable) {
    NSBeep();
    return;
  }
  [self unpack];
  if ([self.members containsObject:item.key])
    [self.members removeObject:item.key];
  else {
    [self.members addObject:item.key];
    self.current = item.key;
  }
  [NSUserDefaults.standardUserDefaults setObject:self.members forKey:DeckKeys];
  [self updateDeck];
  [self.table reloadData];
  [self rebuildLanes];
}
- (void)clearDeck:(id)sender {
  [self.members removeAllObjects];
  [NSUserDefaults.standardUserDefaults removeObjectForKey:DeckKeys];
  [self updateDeck];
  [self.table reloadData];
  [self rebuildLanes];
}
- (void)previous:(id)sender {
  [self step:-1];
}
- (void)next:(id)sender {
  [self step:1];
}
- (NSInteger)numberOfRowsInTableView:(NSTableView *)table {
  return self.items.count;
}
- (id)tableView:(NSTableView *)table
    objectValueForTableColumn:(NSTableColumn *)col
                          row:(NSInteger)row {
  MBExternal *item = self.items[row];
  NSString *id = col.identifier;
  if ([id isEqual:@"item"])
    return item.label;
  if ([id isEqual:@"deck"])
    return item.key && [self.members containsObject:item.key]
               ? @([self.members indexOfObject:item.key] + 1)
               : @"";
  if ([id isEqual:@"x"])
    return @(lround(CGRectGetMidX(item.frame)));
  if (item.ambiguous)
    return [self en:@"Unidentified" zh:@"身份不唯一"];
  if (item.locked)
    return [self en:@"System reserved" zh:@"系统保留"];
  if (!onScreen(item.frame))
    return [self en:@"Off screen" zh:@"屏外"];
  return item.pressable ? [self en:@"Movable? · press" zh:@"可试移 · 可点按"]
                        : [self en:@"Try moving" zh:@"可试移"];
}
- (id<NSPasteboardWriting>)tableView:(NSTableView *)table
              pasteboardWriterForRow:(NSInteger)row {
  MBExternal *item = self.items[row];
  if (!item.key || item.ambiguous || item.locked || !onScreen(item.frame))
    return nil;
  NSPasteboardItem *payload = [NSPasteboardItem new];
  [payload setString:item.key forType:ItemPasteboard];
  return payload;
}
- (NSDragOperation)tableView:(NSTableView *)table
                validateDrop:(id<NSDraggingInfo>)info
                 proposedRow:(NSInteger)row
       proposedDropOperation:(NSTableViewDropOperation)op {
  if (info.draggingSource != table || row < 0 ||
      row >= (NSInteger)self.items.count)
    return NSDragOperationNone;
  [table setDropRow:row dropOperation:NSTableViewDropOn];
  return NSDragOperationMove;
}
- (BOOL)tableView:(NSTableView *)table
       acceptDrop:(id<NSDraggingInfo>)info
              row:(NSInteger)row
    dropOperation:(NSTableViewDropOperation)op {
  if (info.draggingSource != table || row < 0 ||
      row >= (NSInteger)self.items.count)
    return NO;
  [self move:[info.draggingPasteboard stringForType:ItemPasteboard]
          to:self.items[row].key];
  return YES;
}
- (void)move:(NSString *)key to:(NSString *)targetKey {
  if (!key || !targetKey || [key isEqual:targetKey] || self.scanning)
    return;
  self.scanning = YES;
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    NSArray *before = [self snapshot];
    MBExternal *a = resolve(before, key), *b = resolve(before, targetKey);
    BOOL forward = a.frame.origin.x < b.frame.origin.x;
    BOOL posted = self.enabled && commandMove(a, b);
    if (posted)
      [NSThread sleepForTimeInterval:.4];
    NSArray *after = [self snapshot];
    a = resolve(after, key);
    b = resolve(after, targetKey);
    BOOL moved = posted && a && b && onScreen(a.frame) && onScreen(b.frame) &&
                 (forward ? a.frame.origin.x > b.frame.origin.x
                          : a.frame.origin.x < b.frame.origin.x);
    dispatch_async(dispatch_get_main_queue(), ^{
      self.scanning = NO;
      if (!self.enabled)
        return;
      self.items = after;
      [self.table reloadData];
      [self rebuildLanes];
      [self captureIcons];
      if (moved) {
        NSMutableArray *order = [NSMutableArray array];
        for (MBExternal *item in after)
          if (item.key && !item.ambiguous)
            [order addObject:item.key];
        [NSUserDefaults.standardUserDefaults setObject:order forKey:LastOrder];
      }
      [self status:moved ? [self en:@"Move verified in the system menu bar."
                                 zh:@"已通过系统菜单栏坐标验证移动。"]
                         : [self en:@"Move not verified. Check input "
                                    @"permission, visibility or a system lock."
                                 zh:@"未验证到移动。请检查输入权限、可见性或系"
                                    @"统锁定。"]];
    });
  });
}
// Replay a saved relative position only for the item the user selected.
// Other applications can launch, quit or rearrange their icons between scans.
- (void)restoreSelected:(id)sender {
  MBExternal *item = self.selected;
  NSArray<NSString *> *order =
      [NSUserDefaults.standardUserDefaults stringArrayForKey:LastOrder];
  if (!item.key || ![order containsObject:item.key]) {
    [self status:[self en:@"No saved position for this item."
                       zh:@"此项目尚无已保存位置。"]];
    return;
  }
  NSInteger index = [order indexOfObject:item.key];
  for (NSInteger i = index - 1; i >= 0; i--) {
    MBExternal *left = resolve(self.items, order[i]);
    if (!left || !onScreen(left.frame))
      continue;
    if (item.frame.origin.x < left.frame.origin.x) {
      [self move:item.key to:left.key];
      return;
    }
    break;
  }
  for (NSUInteger i = index + 1; i < order.count; i++) {
    MBExternal *right = resolve(self.items, order[i]);
    if (!right || !onScreen(right.frame))
      continue;
    if (item.frame.origin.x > right.frame.origin.x) {
      [self move:item.key to:right.key];
      return;
    }
    break;
  }
  [self status:[self en:@"No move needed between the available neighbours."
                     zh:@"按可用相邻项目判断，无需移动。"]];
}
- (void)shift:(NSButton *)sender {
  NSInteger row = self.table.selectedRow, other = row + sender.tag;
  if (row >= 0 && other >= 0 && other < (NSInteger)self.items.count)
    [self move:self.items[row].key to:self.items[other].key];
}
- (void)addLane:(BOOL)deck to:(NSStackView *)stack {
  [stack addArrangedSubview:[NSTextField
                                labelWithString:deck ? @"Deck"
                                                     : [self en:@"Menu bar"
                                                             zh:@"菜单栏"]]];
  NSScrollView *scroll = [NSScrollView new];
  scroll.hasHorizontalScroller = YES;
  scroll.autohidesScrollers = YES;
  scroll.borderType = NSBezelBorder;
  MBIconLane *lane =
      [[MBIconLane alloc] initWithFrame:NSMakeRect(0, 0, 600, 38)];
  lane.owner = self;
  lane.deckLane = deck;
  if (deck)
    self.deckLane = lane;
  else
    self.systemLane = lane;
  scroll.documentView = lane;
  [stack addArrangedSubview:scroll];
  [scroll.widthAnchor constraintEqualToAnchor:stack.widthAnchor constant:-24]
      .active = YES;
  [scroll.heightAnchor constraintEqualToConstant:40].active = YES;
}
- (void)rebuildLanes {
  if (!self.systemLane)
    return;
  NSMutableArray *visible = [NSMutableArray array],
                 *deck = [NSMutableArray array];
  for (MBExternal *item in self.items)
    if (onScreen(item.frame))
      [visible addObject:item];
  for (NSString *key in self.members) {
    MBExternal *item = resolve(self.items, key);
    if (item)
      [deck addObject:item];
  }
  for (MBIconLane *lane in @[ self.systemLane, self.deckLane ]) {
    lane.rows = lane.deckLane ? deck : visible;
    [lane
        setFrameSize:NSMakeSize(MAX(lane.enclosingScrollView.contentSize.width,
                                    8 + tileWidth * lane.rows.count),
                                38)];
  }
}
- (void)captureIcons {
  NSUInteger generation = ++self.captureGeneration;
  NSMutableDictionary *members = [NSMutableDictionary dictionary];
  for (NSString *key in self.members)
    if (self.icons[key])
      members[key] = self.icons[key];
  self.icons = members;
  if (!self.panel.visible)
    return;
  if (!CGPreflightScreenCaptureAccess()) {
    [self.icons removeAllObjects];
    [self status:[self en:@"Open Maka Settings to allow screen capture for status item "
                          @"images, then refresh."
                       zh:@"请在 Maka 设置中启用屏幕录制，然后刷新图标。"]];
    return;
  }
  if (@available(macOS 15.2, *))
    for (MBExternal *item in self.systemLane.rows) {
      CGRect r = item.frame;
      if (!matchesPoint(item, CGPointMake(CGRectGetMidX(r), CGRectGetMidY(r))))
        continue;
      [SCScreenshotManager
          captureImageInRect:r
           completionHandler:^(CGImageRef image, NSError *__unused error) {
             if (!image)
               return;
             NSImage *icon = [[NSImage alloc] initWithCGImage:image
                                                         size:r.size];
             dispatch_async(dispatch_get_main_queue(), ^{
               if (self.captureGeneration == generation && self.panel.visible) {
                 item.thumbnail = icon;
                 if (item.key && !item.ambiguous)
                   self.icons[item.key] = icon;
                 self.systemLane.needsDisplay = YES;
                 self.deckLane.needsDisplay = YES;
               }
             });
           }];
    }
}
- (void)dropIcon:(NSString *)key
            from:(MBIconLane *)source
            into:(MBIconLane *)lane
              at:(NSInteger)slot {
  MBExternal *item = resolve(self.items, key);
  if (!item || item.locked || self.scanning)
    return;
  if (lane.deckLane || source.deckLane) {
    if (lane.deckLane && !item.pressable)
      return;
    [self unpack];
    NSUInteger old = [self.members indexOfObject:key];
    if (old != NSNotFound) {
      [self.members removeObjectAtIndex:old];
      if ((NSInteger)old < slot)
        slot--;
    }
    if (lane.deckLane) {
      [self.members
          insertObject:key
               atIndex:MIN(self.members.count, (NSUInteger)MAX(0, slot))];
      self.current = key;
    }
    [NSUserDefaults.standardUserDefaults setObject:self.members
                                            forKey:DeckKeys];
    [self updateDeck];
    [self.table reloadData];
    [self rebuildLanes];
    return;
  }
  NSInteger old = [lane.rows indexOfObject:item];
  if (slot == old || slot == old + 1)
    return;
  NSInteger target = slot > old ? slot - 1 : slot;
  if (target >= 0 && target < (NSInteger)lane.rows.count) {
    MBExternal *neighbor = lane.rows[target];
    if (!neighbor.key || neighbor.ambiguous) {
      [self status:[self en:@"Destination identity is ambiguous. Refreshing."
                         zh:@"目标身份不唯一，正在刷新。"]];
      [self refresh];
      return;
    }
    [self move:key to:neighbor.key];
  }
}
- (void)open {
  if (!self.panel) {
    self.panel =
        [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 860, 570)
                                   styleMask:NSWindowStyleMaskTitled |
                                             NSWindowStyleMaskClosable |
                                             NSWindowStyleMaskResizable
                                     backing:NSBackingStoreBuffered
                                       defer:NO];
    self.panel.releasedWhenClosed = NO;
    self.panel.title = [self en:@"System menu bar & Deck"
                             zh:@"系统菜单栏与 Deck"];
    NSStackView *stack = [NSStackView new];
    stack.orientation = NSUserInterfaceLayoutOrientationVertical;
    stack.alignment = NSLayoutAttributeLeading;
    stack.edgeInsets = NSEdgeInsetsMake(12, 12, 12, 12);
    stack.spacing = 8;
    self.panel.contentView = stack;
    [self addLane:NO to:stack];
    [self addLane:YES to:stack];
    NSScrollView *scroll = [NSScrollView new];
    scroll.hasVerticalScroller = YES;
    self.table = [NSTableView new];
    self.table.dataSource = self;
    self.table.delegate = self;
    self.table.usesAlternatingRowBackgroundColors = YES;
    for (NSArray *spec in @[
           @[ @"item", [self en:@"Item" zh:@"状态项"], @340 ],
           @[ @"x", @"x (pt)", @65 ],
           @[ @"status", [self en:@"Access" zh:@"状态"], @155 ],
           @[ @"deck", @"Deck", @55 ]
         ]) {
      NSTableColumn *col = [[NSTableColumn alloc] initWithIdentifier:spec[0]];
      col.title = spec[1];
      col.width = [spec[2] doubleValue];
      [self.table addTableColumn:col];
    }
    [self.table registerForDraggedTypes:@[ ItemPasteboard ]];
    [self.table setDraggingSourceOperationMask:(NSDragOperationMove |
                                                NSDragOperationCopy)
                                      forLocal:YES];
    scroll.documentView = self.table;
    [stack addArrangedSubview:scroll];
    [scroll.widthAnchor constraintEqualToAnchor:stack.widthAnchor constant:-24]
        .active = YES;
    NSStackView *buttons = [NSStackView new];
    [stack addArrangedSubview:buttons];
    NSArray *actions = @[
      @[ @"Refresh", @"刷新", @"refresh" ],
      @[ @"←", @"←", @"shift:" ],
      @[ @"→", @"→", @"shift:" ],
      @[ @"± Deck", @"加入/移出 Deck", @"toggleMember:" ],
      @[ @"‹", @"‹", @"previous:" ], @[ @"›", @"›", @"next:" ],
      @[ @"Clear Deck", @"清空 Deck", @"clearDeck:" ]
    ];
    for (NSArray *spec in actions) {
      if ([spec[2] isEqual:@"toggleMember:"]) {
        MBDeckDrop *drop =
            [MBDeckDrop buttonWithTitle:[self en:spec[0] zh:spec[1]]
                                 target:self
                                 action:@selector(toggleMember:)];
        drop.owner = self;
        [drop registerForDraggedTypes:@[ ItemPasteboard ]];
        [buttons addArrangedSubview:drop];
        continue;
      }
      NSButton *button =
          [NSButton buttonWithTitle:[self en:spec[0] zh:spec[1]]
                             target:self
                             action:NSSelectorFromString(spec[2])];
      button.tag = [spec[0] isEqual:@"←"] ? -1 : 1;
      [buttons addArrangedSubview:button];
    }
    NSStackView *deckButtons = [NSStackView new];
    [stack addArrangedSubview:deckButtons];
    [deckButtons
        addArrangedSubview:[NSButton buttonWithTitle:[self en:@"Pack / expand"
                                                           zh:@"收纳 / 展开"]
                                              target:self
                                              action:@selector(pack:)]];
    [deckButtons
        addArrangedSubview:
            [NSButton buttonWithTitle:[self en:@"Recall selected position"
                                            zh:@"恢复所选位置"]
                               target:self
                               action:@selector(restoreSelected:)]];
    for (NSNumber *d in @[ @(-1), @1 ]) {
      NSButton *b =
          [NSButton buttonWithTitle:d.integerValue < 0 ? @"Deck ←" : @"Deck →"
                             target:self
                             action:@selector(memberOrder:)];
      b.tag = d.integerValue;
      [deckButtons addArrangedSubview:b];
    }
    self.notice = [NSTextField
        wrappingLabelWithString:
            [self
                en:@"Drag a visible item onto its destination. Scroll the Deck "
                   @"to switch, click to open."
                zh:@"拖动可见项目到目标位置。滚动 Deck 切换成员，点按打开。"]];
    [stack addArrangedSubview:self.notice];
    [self.panel center];
  }
  [NSApp activateIgnoringOtherApps:YES];
  self.panel.delegate = self;
  [self.panel makeKeyAndOrderFront:nil];
  [self refresh];
}
@end
static MBSystemItems *owner;

void maka_system_items(bool enabled, bool open, bool english) {
  if (!enabled) {
    owner.enabled = NO;
    [owner updateDeck];
    [owner.panel close];
    owner.panel.delegate = nil;
    owner.panel = nil;
    owner.items = nil;
    owner = nil;
    return;
  }
  if (!owner)
    owner = [MBSystemItems new];
  owner.enabled = enabled;
  owner.english = english;
  [owner updateDeck];
  if (open)
    [owner open];
  else if (owner.members.count && !owner.items)
    [owner refresh];
}
