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

#import <UIKit/UIKit.h>

void maka_copy_model_invite(NSString *uri) {
    [UIPasteboard.generalPasteboard setItems:@[@{@"public.utf8-plain-text": uri}]
                                    options:@{UIPasteboardOptionLocalOnly: @YES,
                                              UIPasteboardOptionExpirationDate: [NSDate dateWithTimeIntervalSinceNow:60]}];
}

typedef void (^MakaPasteReply)(NSString *);

@interface MakaPairingPasteView : UIView
@property(nonatomic, copy) MakaPasteReply reply;
@property(nonatomic) NSUInteger request;
@property(nonatomic) BOOL disabled;
@property(nonatomic) UIUserInterfaceStyle appliedStyle;
@property(nonatomic, weak) UIPasteControl *control API_AVAILABLE(ios(16.0));
@end

@implementation MakaPairingPasteView
- (void)updatePasteControl {
    if (@available(iOS 16.0, *)) {
        UITraitCollection *traits = self.traitCollection;
        if (!self.window || (self.control && self.appliedStyle == traits.userInterfaceStyle)) return;

        // Secure Paste snapshots its colors when the control is created.
        [self.control removeFromSuperview];
        self.appliedStyle = traits.userInterfaceStyle;
        UIPasteControlConfiguration *configuration = [UIPasteControlConfiguration new];
        configuration.baseBackgroundColor = [UIColor.systemGray4Color resolvedColorWithTraitCollection:traits];
        configuration.baseForegroundColor = [UIColor.labelColor resolvedColorWithTraitCollection:traits];
        configuration.cornerStyle = UIButtonConfigurationCornerStyleMedium;
        UIPasteControl *control = [[UIPasteControl alloc] initWithConfiguration:configuration];
        self.control = control;
        control.frame = self.bounds;
        control.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        control.target = self;
        control.enabled = !self.disabled;
        [self addSubview:control];
    }
}

- (void)didMoveToWindow {
    [super didMoveToWindow];
    [self updatePasteControl];
}

- (void)traitCollectionDidChange:(UITraitCollection *)previousTraitCollection {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    // Minimum deployment target is iOS 15; UIPasteControl runs on iOS 16 where registerForTraitChanges is unavailable.
    [super traitCollectionDidChange:previousTraitCollection];
#pragma clang diagnostic pop
    [self updatePasteControl];
}

- (void)pasteItemProviders:(NSArray<NSItemProvider *> *)providers {
    NSItemProvider *provider = providers.firstObject;
    Class type = [provider canLoadObjectOfClass:NSString.class] ? NSString.class : NSURL.class;
    if (![provider canLoadObjectOfClass:type]) return;

    NSUInteger request = ++self.request;
    self.reply(nil);
    __weak MakaPairingPasteView *weakView = self;
    [provider loadObjectOfClass:type completionHandler:^(id<NSItemProviderReading> item, NSError *error) {
        dispatch_async(dispatch_get_main_queue(), ^{
            MakaPairingPasteView *view = weakView;
            if (!view.window || view.request != request) return;
            if (error || !item) {
                NSLog(@"Pairing paste failed: %@ %ld", error.domain, (long)error.code);
                return;
            }
            view.reply(type == NSURL.class ? [(NSURL *)item absoluteString] : (NSString *)item);
        });
    }];
}
@end

UIView *maka_pairing_paste(MakaPasteReply reply) NS_RETURNS_RETAINED {
    MakaPairingPasteView *view = [MakaPairingPasteView new];
    view.reply = reply;
    view.pasteConfiguration = [[UIPasteConfiguration alloc] initWithAcceptableTypeIdentifiers:
        [NSString.readableTypeIdentifiersForItemProvider arrayByAddingObjectsFromArray:NSURL.readableTypeIdentifiersForItemProvider]];
    return view;
}

void maka_pairing_paste_disabled(MakaPairingPasteView *view, bool disabled) {
    if (@available(iOS 16.0, *)) {
        if (disabled) view.request++;
        view.disabled = disabled;
        view.control.enabled = !disabled;
    }
}
