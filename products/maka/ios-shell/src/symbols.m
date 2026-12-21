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
@property(nonatomic) BOOL disclosure;
@property(nonatomic) BOOL active;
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
    view.glyph.contentMode = UIViewContentModeCenter;
    [view addSubview:view.glyph];
    return view;
}

void maka_symbol_tint(MakaSymbol *view, uint32_t rgba) {
    view.glyph.tintColor = [UIColor colorWithRed:(rgba >> 24) / 255.0
                                          green:((rgba >> 16) & 255) / 255.0
                                           blue:((rgba >> 8) & 255) / 255.0
                                          alpha:(rgba & 255) / 255.0];
}

void maka_symbol_set(MakaSymbol *view, bool disclosure, bool active) {
    UIImageView *glyph = view.glyph;
    BOOL sameKind = glyph.image && view.disclosure == disclosure;
    if (sameKind && view.active == active) return;
    BOOL animate = sameKind && view.window && !UIAccessibilityIsReduceMotionEnabled();
    view.disclosure = disclosure;
    view.active = active;
    if (disclosure) {
        if (!sameKind) {
            UIImageSymbolConfiguration *config = [UIImageSymbolConfiguration
                configurationWithPointSize:7 weight:UIImageSymbolWeightSemibold];
            glyph.image = [UIImage systemImageNamed:@"chevron.forward" withConfiguration:config];
        }
        BOOL rtl = view.effectiveUserInterfaceLayoutDirection == UIUserInterfaceLayoutDirectionRightToLeft;
        CGFloat angle = active ? (rtl ? -M_PI_2 : M_PI_2) : 0;
        [UIView animateWithDuration:animate ? 0.2 : 0
                              delay:0
                            options:UIViewAnimationOptionBeginFromCurrentState | UIViewAnimationOptionAllowUserInteraction
                         animations:^{ glyph.transform = CGAffineTransformMakeRotation(angle); }
                         completion:nil];
        return;
    }
    glyph.transform = CGAffineTransformIdentity;
    UIImageSymbolConfiguration *config = [UIImageSymbolConfiguration
        configurationWithPointSize:14 weight:UIImageSymbolWeightMedium];
    UIImage *image = [UIImage systemImageNamed:(active ? @"checkmark" : @"doc.on.doc")
                             withConfiguration:config];
    if (@available(iOS 17.0, *)) {
        if (image && animate && active) {
            [glyph setSymbolImage:image withContentTransition:[NSSymbolReplaceContentTransition transition]];
            return;
        }
    }
    glyph.image = image;
}
