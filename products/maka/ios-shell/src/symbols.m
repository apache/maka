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

@interface MakaSymbol : UIView
@property(nonatomic, strong) UIImageView *glyph;
@property(nonatomic, copy) NSString *name;
@end

@implementation MakaSymbol
- (void)layoutSubviews {
    [super layoutSubviews];
    self.glyph.bounds = self.bounds;
    self.glyph.center = CGPointMake(CGRectGetMidX(self.bounds), CGRectGetMidY(self.bounds));
}
@end

UIView *maka_symbol_new(void) NS_RETURNS_RETAINED {
    MakaSymbol *view = [MakaSymbol new];
    view.userInteractionEnabled = NO;
    view.accessibilityElementsHidden = YES;
    view.glyph = [UIImageView new];
    view.glyph.contentMode = UIViewContentModeScaleAspectFit;
    [view addSubview:view.glyph];
    return view;
}

void maka_symbol_set(MakaSymbol *view, NSString *name) {
    if ([view.name isEqualToString:name]) return;
    BOOL animate = view.name && view.window && !UIAccessibilityIsReduceMotionEnabled();
    view.name = name;
    UIImageView *glyph = view.glyph;
    if ([name hasPrefix:@"chevron."]) {
        glyph.tintColor = UIColor.tertiaryLabelColor;
        if (!glyph.image) glyph.image = [UIImage systemImageNamed:@"chevron.forward"];
        BOOL rtl = view.effectiveUserInterfaceLayoutDirection == UIUserInterfaceLayoutDirectionRightToLeft;
        CGFloat angle = [name isEqualToString:@"chevron.down"] ? (rtl ? -M_PI_2 : M_PI_2) : 0;
        [UIView animateWithDuration:animate ? 0.2 : 0
                              delay:0
                            options:UIViewAnimationOptionBeginFromCurrentState | UIViewAnimationOptionAllowUserInteraction
                         animations:^{ glyph.transform = CGAffineTransformMakeRotation(angle); }
                         completion:nil];
        return;
    }
    glyph.tintColor = [name hasSuffix:@".circle"] ? UIColor.whiteColor : UIColor.labelColor;
    UIImage *image = [UIImage systemImageNamed:name];
    if (@available(iOS 17.0, *)) {
        if (animate && ![name isEqualToString:@"arrow.down.circle"]) {
            [glyph setSymbolImage:image withContentTransition:[NSSymbolReplaceContentTransition transition]];
            return;
        }
    }
    glyph.image = image;
}
