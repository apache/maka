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

// Compile as one translation unit to inspect ownership at the public C boundary.
#import "../src/appkit/menu_bar/MenuBar.m"
#import "../src/appkit/menu_bar/SystemItems.m"

// Exercise the real panel and status items without reading any foreign app.
@interface MBProbeItems : MBSystemItems
@end
@implementation MBProbeItems
- (NSArray *)snapshot { return @[]; }
@end

int main(void) {
  @autoreleasepool {
    NSApplication *app = NSApplication.sharedApplication;
    [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
    [app finishLaunching];
    const char *layout = "{\"locale\":\"en\",\"layout\":[\"group\",\"trio\",\"disk\"],"
                         "\"rings\":[\"cpu\",\"memory\",\"battery\"]}";
    NSCAssert(maka_menu_bar_configure(layout), @"Valid configuration");
    NSCAssert(strip.items.count == 4 && strip.items[@"trio"].button.image.template,
              @"Group, divider, rings and metric");
    NSTimer *timer = strip.timer;
    NSCAssert(timer.valid, @"Metric sampler running");
    for (NSString *invalid in @[
           @"null", @"{", @"{\"locale\":7,\"layout\":[],\"rings\":[]}",
           @"{\"locale\":\"en\",\"layout\":[\"group\",\"group\"],\"rings\":[]}",
           @"{\"locale\":\"en\",\"layout\":[\"trio\"],\"rings\":[\"disk\"]}",
           @"{\"locale\":\"en\",\"layout\":[\"bogus\"],\"rings\":[]}" ]) {
      NSCAssert(!maka_menu_bar_configure(invalid.UTF8String) && timer == strip.timer,
                @"Invalid input preserves existing configuration");
    }
    MBStrip *previous = strip;
    NSCAssert(maka_menu_bar_configure("{\"locale\":\"en\",\"layout\":[],\"rings\":[]}"),
              @"Empty layout accepted");
    NSCAssert(!strip && !timer.valid && !previous.items.count && !previous.meter,
              @"No timer, metrics or status items after disable");

    MBProbeItems *system = [MBProbeItems new];
    system.members = [NSMutableArray arrayWithObject:@"test/member"];
    owner = system;
    maka_system_items(true, true, true);
    NSPanel *panel = system.panel;
    NSCAssert(panel.visible && system.deck.button, @"Panel and deck created");
    system.boundary = [system newBoundary];
    maka_system_items(false, false, false);
    NSCAssert(!owner && !system.deck && !system.boundary && !panel.visible,
              @"No active owner, panel, deck or boundary after disable");
    maka_system_items(false, false, false);
    maka_menu_bar_clear();
    puts("PASS: status items, validation, panel/deck, idempotent cleanup");
  }
}
