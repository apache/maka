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

typedef void (^Jump)(NSString *, double);

@interface MakaChatRotors : UIView
@property(nonatomic, copy) Jump jump;
@property(nonatomic, copy) NSArray<NSString *> *labels;
@property(nonatomic, weak) UIView *list;
@end

static BOOL visible(UIView *view) {
    return view.window && !view.hidden && view.alpha > 0.01 && !view.accessibilityElementsHidden;
}

// NSH exposes text containing links as an ordered array of UIAccessibilityElements.
static id firstElement(id node) {
    if ([node isKindOfClass:UIView.class] && !visible(node)) return nil;
    if ([node isAccessibilityElement]) return CGRectIsEmpty([node accessibilityFrame]) ? nil : node;
    NSArray *children = [node accessibilityElements];
    if (!children && [node isKindOfClass:UIView.class]) children = [node subviews];
    for (id child in children) {
        id element = firstElement(child);
        if (element) return element;
    }
    return nil;
}

// TextView owns the accessible button; the app renders only its icon.
static BOOL containsExpandIcon(UIView *view) {
    if (!visible(view)) return NO;
    if ([view.accessibilityIdentifier isEqualToString:@"chat-code"]) return YES;
    for (UIView *child in view.subviews) {
        if (containsExpandIcon(child)) return YES;
    }
    return NO;
}

static void collect(UIView *view, NSString *marker, NSMutableArray<UIView *> *matches) {
    if (!visible(view)) return;
    if ([view.accessibilityIdentifier isEqualToString:marker]) {
        [matches addObject:view];
        return;
    }
    if (view.isAccessibilityElement) {
        if ([marker isEqualToString:@"chat-code"] &&
            (view.accessibilityTraits & UIAccessibilityTraitButton) && containsExpandIcon(view)) {
            [matches addObject:view];
        }
        return;
    }
    for (UIView *child in view.subviews) collect(child, marker, matches);
}

// Recycled cells may be out of order. Center-aligned header controls can differ in height.
static BOOL precedes(CGRect a, CGRect b) {
    CGFloat band = MIN(CGRectGetHeight(a), CGRectGetHeight(b)) / 2;
    if (fabs(CGRectGetMidY(a) - CGRectGetMidY(b)) < band) {
        return CGRectGetMinX(a) < CGRectGetMinX(b);
    }
    return CGRectGetMinY(a) < CGRectGetMinY(b);
}

@implementation MakaChatRotors

- (UIAccessibilityCustomRotorItemResult *)find:(NSString *)marker
                                    predicate:(UIAccessibilityCustomRotorSearchPredicate *)predicate {
    UIView *list = self.list;
    if (!list.window) return nil;
    for (UIView *parent = list.superview; parent; parent = parent.superview) {
        if (!visible(parent)) return nil;
    }
    id current = predicate.currentItem.targetElement;
    UIView *origin = [current isKindOfClass:UIView.class] ? current : nil;
    if ([current isKindOfClass:UIAccessibilityElement.class]) origin = [current accessibilityContainer];
    BOOL inside = [origin isKindOfClass:UIView.class] && [origin isDescendantOfView:list];
    BOOL next = predicate.searchDirection == UIAccessibilityCustomRotorDirectionNext;
    NSMutableArray<UIView *> *matches = [NSMutableArray array];
    collect(list, marker, matches);

    CGRect start = inside ? [current accessibilityFrame] : CGRectZero;
    CGRect best = CGRectZero;
    id target = nil;
    UIView *row = nil;
    for (UIView *scope in matches) {
        if (inside && [origin isDescendantOfView:scope]) continue;
        id element = firstElement(scope);
        if (!element || element == current) continue;
        CGRect frame = [element accessibilityFrame];
        if (inside && !(next ? precedes(start, frame) : precedes(frame, start))) continue;
        if (target && !(next ? precedes(frame, best) : precedes(best, frame))) continue;
        UIView *cell = scope;
        while (cell && cell != list && ![cell.accessibilityIdentifier hasPrefix:@"chat-row:"]) {
            cell = cell.superview;
        }
        if (!cell || cell == list) continue;
        best = frame;
        target = element;
        row = cell;
    }
    if (!target) return nil;
    CGFloat depth = CGRectGetMinY([target accessibilityFrame]) - CGRectGetMinY(row.accessibilityFrame);
    self.jump(row.accessibilityIdentifier, depth);
    return [[UIAccessibilityCustomRotorItemResult alloc] initWithTargetElement:target targetRange:nil];
}

- (void)install {
    NSArray *markers = @[@"chat-user", @"chat-agent", @"chat-code", @"chat-error"];
    if (!self.list) return;
    if (self.labels.count != markers.count) {
        self.list.accessibilityCustomRotors = nil;
        return;
    }
    NSMutableArray *rotors = [NSMutableArray array];
    __weak MakaChatRotors *owner = self;
    for (NSUInteger i = 0; i < markers.count; i++) {
        NSString *marker = markers[i];
        [rotors addObject:[[UIAccessibilityCustomRotor alloc]
            initWithName:self.labels[i]
            itemSearchBlock:^UIAccessibilityCustomRotorItemResult *(UIAccessibilityCustomRotorSearchPredicate *p) {
                return [owner find:marker predicate:p];
            }]];
    }
    self.list.accessibilityCustomRotors = rotors;
}

- (void)didMoveToWindow {
    [super didMoveToWindow];
    self.list.accessibilityCustomRotors = nil;
    self.list = nil;
    if (!self.window) return;
    for (UIView *view = self.superview; view; view = view.superview) {
        if ([view isKindOfClass:UIScrollView.class]) {
            self.list = view;
            [self install];
            return;
        }
    }
}
@end

UIView *maka_rotors_create(Jump jump) NS_RETURNS_RETAINED {
    MakaChatRotors *view = [MakaChatRotors new];
    view.jump = jump;
    return view;
}

void maka_rotors_labels(MakaChatRotors *view, NSArray<NSString *> *labels) {
    view.labels = labels;
    [view install];
}
