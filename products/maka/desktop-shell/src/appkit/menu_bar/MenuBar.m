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
#import <IOKit/ps/IOPowerSources.h>
#import <mach/mach.h>

// All four samples use a fraction of capacity. NSNull distinguishes an absent
// reading from a valid empty battery, idle processor or empty volume.
static NSDictionary *reading(NSNumber *fraction, NSString *detail) {
  return @{@"fraction" : fraction ?: NSNull.null, @"detail" : detail};
}

@interface MBMeter : NSObject {
  host_cpu_load_info_data_t previous;
  BOOL havePrevious;
}
- (NSDictionary *)sample:(BOOL)english;
@end
@implementation MBMeter
- (NSDictionary *)sample:(BOOL)en {
  NSMutableDictionary *result = [NSMutableDictionary dictionary];
  mach_port_t host = mach_host_self();
  host_cpu_load_info_data_t ticks;
  mach_msg_type_number_t count = HOST_CPU_LOAD_INFO_COUNT;
  NSNumber *cpu = nil;
  if (host_statistics(host, HOST_CPU_LOAD_INFO, (host_info_t)&ticks, &count) ==
      KERN_SUCCESS) {
    uint64_t total = 0, idle = 0;
    for (int i = 0; i < CPU_STATE_MAX; i++) {
      uint32_t delta = ticks.cpu_ticks[i] - previous.cpu_ticks[i];
      total += delta;
      if (i == CPU_STATE_IDLE)
        idle = delta;
    }
    if (havePrevious && total)
      cpu = @(1.0 - (double)idle / total);
    previous = ticks;
    havePrevious = YES;
  } else
    havePrevious = NO;
  result[@"cpu"] = reading(cpu, en ? @"All cores · busy time since last sample"
                                   : @"所有核心 · 上次采样以来的忙碌时间占比");
  vm_statistics64_data_t vm;
  count = HOST_VM_INFO64_COUNT;
  NSNumber *memory = nil;
  NSString *memoryDetail =
      en ? @"Active + wired + compressed" : @"活跃 + 锁定 + 压缩内存";
  if (host_statistics64(host, HOST_VM_INFO64, (host_info64_t)&vm, &count) ==
      KERN_SUCCESS) {
    uint64_t bytes =
        ((uint64_t)vm.active_count + vm.wire_count + vm.compressor_page_count) *
        vm_kernel_page_size;
    uint64_t total = NSProcessInfo.processInfo.physicalMemory;
    if (total)
      memory = @(MIN(1., (double)bytes / total));
    memoryDetail =
        [NSString stringWithFormat:@"%@ · %.1f / %.1f GiB", memoryDetail,
                                   bytes / 1073741824., total / 1073741824.];
  }
  mach_port_deallocate(mach_task_self(), host);
  result[@"memory"] = reading(memory, memoryDetail);
  NSURL *volume = [NSURL fileURLWithPath:@"/System/Volumes/Data"];
  NSDictionary *capacity = [volume resourceValuesForKeys:@[
    NSURLVolumeTotalCapacityKey, NSURLVolumeAvailableCapacityKey
  ]
                                                   error:nil];
  double total = [capacity[NSURLVolumeTotalCapacityKey] doubleValue];
  double used =
      MAX(0, total - [capacity[NSURLVolumeAvailableCapacityKey] doubleValue]);
  BOOL known = total > 0 && capacity[NSURLVolumeAvailableCapacityKey];
  result[@"disk"] =
      reading(known ? @(used / total) : nil,
              known ? [NSString stringWithFormat:@"%.1f / %.1f GB", used / 1e9,
                                                 total / 1e9]
                    : @"—");
  id info = CFBridgingRelease(IOPSCopyPowerSourcesInfo());
  NSArray *sources = info ? CFBridgingRelease(IOPSCopyPowerSourcesList(
                                (__bridge CFTypeRef)info))
                          : nil;
  result[@"battery"] = reading(nil, en ? @"No battery reading" : @"无电池读数");
  for (id source in sources) {
    NSDictionary *ps = (__bridge NSDictionary *)IOPSGetPowerSourceDescription(
        (__bridge CFTypeRef)info, (__bridge CFTypeRef)source);
    if (![ps[@"Type"] isEqual:@"InternalBattery"] || !ps[@"Current Capacity"] ||
        [ps[@"Max Capacity"] doubleValue] <= 0)
      continue;
    BOOL charging = [ps[@"Is Charging"] boolValue];
    BOOL plugged = [ps[@"Power Source State"] isEqual:@"AC Power"];
    result[@"battery"] =
        reading(@(MAX(0, MIN(1, [ps[@"Current Capacity"] doubleValue] /
                                    [ps[@"Max Capacity"] doubleValue]))),
                charging  ? (en ? @"Charging ⚡" : @"充电中 ⚡")
                : plugged ? (en ? @"Connected to power" : @"已连接电源")
                          : (en ? @"On battery" : @"使用电池"));
    break;
  }
  return result;
}
@end

static NSDictionary *labels(BOOL en) {
  return @{
    @"cpu" : @"CPU",
    @"memory" : en ? @"RAM" : @"内存",
    @"disk" : en ? @"Disk" : @"磁盘",
    @"battery" : en ? @"Battery" : @"电量"
  };
}
static NSString *percent(NSDictionary *value) {
  NSNumber *n = value[@"fraction"];
  return [n isKindOfClass:NSNumber.class]
             ? [NSString stringWithFormat:@"%.0f%%", 100 * n.doubleValue]
             : @"—";
}

// One template image lets AppKit tint the gauges in light, dark and selected
// states.
static NSImage *rings(NSArray *metrics, NSDictionary *samples) {
  NSImage *image = [NSImage
       imageWithSize:NSMakeSize(18, 18)
             flipped:NO
      drawingHandler:^BOOL(NSRect __unused rect) {
        [metrics enumerateObjectsUsingBlock:^(NSString *key, NSUInteger i,
                                              BOOL *__unused stop) {
          NSPoint center = NSMakePoint(9, 9);
          CGFloat r = 7.8 - 2.6 * i;
          NSBezierPath *track = [NSBezierPath
              bezierPathWithOvalInRect:NSMakeRect(9 - r, 9 - r, 2 * r, 2 * r)];
          track.lineWidth = 1.6;
          [[NSColor.blackColor colorWithAlphaComponent:0.19] setStroke];
          [track stroke];
          NSNumber *f = samples[key][@"fraction"];
          [NSColor.blackColor setStroke];
          NSBezierPath *arc = NSBezierPath.bezierPath;
          arc.lineWidth = 1.6;
          arc.lineCapStyle = NSLineCapStyleRound;
          if ([f isKindOfClass:NSNumber.class]) {
            if (f.doubleValue > 0)
              [arc appendBezierPathWithArcWithCenter:center
                                              radius:r
                                          startAngle:90
                                            endAngle:90 - 360 * f.doubleValue
                                           clockwise:YES];
          }
          [arc stroke];
        }];
        return YES;
      }];
  image.template = YES;
  return image;
}

@interface MBStrip : NSObject
@property(nonatomic, strong) MBMeter *meter;
@property(nonatomic, strong)
    NSMutableDictionary<NSString *, NSStatusItem *> *items;
@property(nonatomic, strong) NSTimer *timer;
@property(nonatomic, copy) NSArray *layout;
@property(nonatomic, copy) NSArray *metrics;
@property(nonatomic) BOOL collapsed;
@property(nonatomic) BOOL english;
@end
@implementation MBStrip
- (void)updateGroup {
  NSStatusItem *divider = self.items[@"divider"],
               *control = self.items[@"group"];
  CGFloat width = 10000;
  for (NSScreen *screen in NSScreen.screens)
    width = MAX(width, 2 * screen.frame.size.width);
  divider.length = self.collapsed ? width : 16;
  divider.button.title = self.collapsed ? @"" : @"│";
  NSString *hint = self.english ? @"Command-drag icons left of the divider"
                                : @"按住 ⌘ 将图标拖到分隔线左侧";
  divider.button.toolTip = hint;
  control.button.title = self.collapsed ? @"‹" : @"›";
  control.button.toolTip =
      self.collapsed ? (self.english ? @"Reveal icons" : @"展开图标")
                     : (self.english ? @"Collapse icons" : @"折叠图标");
  [control.button setAccessibilityLabel:control.button.toolTip];
}
- (void)toggle:(id)sender {
  self.collapsed = !self.collapsed;
  [self updateGroup];
}
- (void)refresh {
  NSDictionary *samples = [self.meter sample:self.english];
  for (NSString *key in self.layout) {
    if ([key isEqual:@"group"])
      continue;
    NSStatusBarButton *button = self.items[key].button;
    BOOL trio = [key isEqual:@"trio"];
    NSMutableArray *lines = [NSMutableArray array];
    for (NSString *metric in trio ? self.metrics : @[ key ]) {
      NSDictionary *sample = samples[metric];
      NSString *title =
          [NSString stringWithFormat:@"%@ %@", labels(self.english)[metric],
                                     percent(sample)];
      if (trio) {
        NSUInteger i = [self.metrics indexOfObject:metric];
        NSArray *positions = self.english ? @[ @"Outer", @"Middle", @"Inner" ]
                                          : @[ @"外环", @"中环", @"内环" ];
        title = [NSString stringWithFormat:@"%@ · %@", positions[i], title];
      }
      [lines addObject:[title stringByAppendingFormat:@" · %@",
                                                      sample[@"detail"]]];
      if (!trio)
        button.title = title;
    }
    if (trio)
      button.image = rings(self.metrics, samples);
    button.toolTip = [lines componentsJoinedByString:@"\n"];
    [button setAccessibilityLabel:button.toolTip];
  }
}
- (void)configure:(NSDictionary *)config {
  NSArray *layout = config[@"layout"];
  self.metrics = config[@"rings"];
  self.english = ![config[@"locale"] hasPrefix:@"zh"];
  if (![layout isEqual:self.layout]) {
    [self.timer invalidate];
    self.timer = nil;
    for (NSStatusItem *item in self.items.allValues)
      [NSStatusBar.systemStatusBar removeStatusItem:item];
    self.items = [NSMutableDictionary dictionary];
    self.layout = layout;
    if (![layout containsObject:@"group"])
      self.collapsed = NO;
    // AppKit inserts new status items on the left. Keep the slots in user
    // order.
    for (NSString *key in layout.reverseObjectEnumerator) {
      NSStatusItem *item = [NSStatusBar.systemStatusBar
          statusItemWithLength:NSVariableStatusItemLength];
      [item.button setAccessibilityIdentifier:[@"Maka.MenuBar."
                                                  stringByAppendingString:key]];
      self.items[key] = item;
      if ([key isEqual:@"group"]) {
        item.button.target = self;
        item.button.action = @selector(toggle:);
        self.items[@"divider"] =
            [NSStatusBar.systemStatusBar statusItemWithLength:16];
      }
    }
    self.meter = nil;
    if (layout.count > ([layout containsObject:@"group"] ? 1u : 0u)) {
      self.meter = [MBMeter new];
      __weak MBStrip *weak = self;
      self.timer = [NSTimer timerWithTimeInterval:5
                                          repeats:YES
                                            block:^(NSTimer *__unused timer) {
                                              [weak refresh];
                                            }];
      self.timer.tolerance = 0.5;
      [NSRunLoop.mainRunLoop addTimer:self.timer forMode:NSRunLoopCommonModes];
    }
  }
  [self updateGroup];
  if (self.meter)
    [self refresh];
}
@end

// Called on the AppKit main queue. Validate even when invoked outside the UI.
static MBStrip *strip;

void maka_menu_bar_clear(void) {
  [strip configure:@{@"layout": @[], @"rings": @[], @"locale": @"en"}];
  strip = nil;
}

bool maka_menu_bar_configure(const char *json) {
  NSData *data = [NSData dataWithBytes:json length:strlen(json)];
  NSDictionary *config = [NSJSONSerialization JSONObjectWithData:data
                                                         options:0
                                                           error:NULL];
  if (![config isKindOfClass:NSDictionary.class] || config.count != 3)
    return false;
  NSArray *layout = config[@"layout"], *metrics = config[@"rings"];
  if (![layout isKindOfClass:NSArray.class] ||
      ![metrics isKindOfClass:NSArray.class] ||
      ![config[@"locale"] isKindOfClass:NSString.class])
    return false;
  if (layout.count > 6 || metrics.count > 3)
    return false;
  NSSet *keys = [NSSet setWithArray:labels(YES).allKeys];
  NSSet *slots = [NSSet setWithArray:layout],
        *selection = [NSSet setWithArray:metrics];
  if (selection.count != metrics.count || metrics.count > 3 ||
      ([slots containsObject:@"trio"] && metrics.count != 3) ||
      ![selection isSubsetOfSet:keys] || slots.count != layout.count ||
      ![slots isSubsetOfSet:[keys setByAddingObjectsFromArray:@[
                @"group", @"trio"
              ]]])
    return false;
  if (!layout.count) {
    maka_menu_bar_clear();
    return true;
  }
  if (!strip)
    strip = [MBStrip new];
  [strip configure:config];
  return true;
}
