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
#import <objc/runtime.h>

// Only this class, never an item provider representation, carries a reference.
@interface MakaReference : NSObject
@property(copy) NSString *scope;
@property(copy) NSString *key;
@end
@implementation MakaReference
@end

@interface MakaDrag : NSObject <UIDragInteractionDelegate, UIDropInteractionDelegate>
@property(strong) id<UIInteraction> interaction;
@property(strong) MakaReference *reference;
@property(copy) void (^notify)(NSString *);
@property(copy) UIImage *(^image)(void);
@end

@implementation MakaDrag
- (NSArray<UIDragItem *> *)dragInteraction:(UIDragInteraction *)interaction
                 itemsForBeginningSession:(id<UIDragSession>)session {
    NSItemProvider *provider;
    if (self.image) {
        UIImage *image = self.image();
        if (!image) return @[];
        provider = [[NSItemProvider alloc] initWithObject:image];
        provider.suggestedName = @"Image";
    } else {
        provider = [NSItemProvider new];
    }
    UIDragItem *item = [[UIDragItem alloc] initWithItemProvider:provider];
    item.localObject = self.reference;
    return @[item];
}

- (BOOL)dragInteraction:(UIDragInteraction *)interaction
    sessionIsRestrictedToDraggingApplication:(id<UIDragSession>)session {
    return self.reference != nil;
}

- (BOOL)dragInteraction:(UIDragInteraction *)interaction
    sessionAllowsMoveOperation:(id<UIDragSession>)session {
    return NO;
}

- (void)dragInteraction:(UIDragInteraction *)interaction sessionWillBegin:(id<UIDragSession>)session {
    // A file lives on a pushed page. Pop only once UIKit owns the lifted item.
    if (self.notify) self.notify(self.reference.key);
}

- (BOOL)dropInteraction:(UIDropInteraction *)interaction canHandleSession:(id<UIDropSession>)session {
    if (!session.localDragSession || session.items.count != 1) return NO;
    MakaReference *item = session.items.firstObject.localObject;
    return [item isKindOfClass:MakaReference.class] && [item.scope isEqual:self.reference.scope];
}

- (UIDropProposal *)dropInteraction:(UIDropInteraction *)interaction
                   sessionDidUpdate:(id<UIDropSession>)session {
    return [[UIDropProposal alloc] initWithDropOperation:
        [self dropInteraction:interaction canHandleSession:session] ? UIDropOperationCopy : UIDropOperationCancel];
}

- (void)dropInteraction:(UIDropInteraction *)interaction performDrop:(id<UIDropSession>)session {
    if (![self dropInteraction:interaction canHandleSession:session]) return;
    MakaReference *item = session.items.firstObject.localObject;
    if (self.notify) self.notify(item.key);
}
@end

static void install(UIView *view, MakaDrag *delegate, BOOL target) {
    static char key;
    MakaDrag *old = objc_getAssociatedObject(view, &key);
    if (old) [view removeInteraction:old.interaction];
    objc_setAssociatedObject(view, &key, delegate, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    if (!delegate) return;
    if (target) {
        delegate.interaction = [[UIDropInteraction alloc] initWithDelegate:delegate];
    } else {
        UIDragInteraction *drag = [[UIDragInteraction alloc] initWithDelegate:delegate];
        drag.enabled = YES;
        delegate.interaction = drag;
    }
    [view addInteraction:delegate.interaction];
}

void maka_reference_drag(UIView *view, NSString *scope, NSString *key, void (^notify)(NSString *)) {
    if (!scope.length) return install(view, nil, NO);
    MakaDrag *delegate = [MakaDrag new];
    delegate.reference = [MakaReference new];
    delegate.reference.scope = scope;
    delegate.reference.key = key;
    delegate.notify = notify;
    install(view, delegate, !key.length);
}

void maka_image_drag(UIView *view, const void *bytes, NSUInteger length, void (^keepAlive)(void)) {
    MakaDrag *delegate = [MakaDrag new];
    // Borrow the live blob until release. Export pixels, not the original file or metadata.
    NSData *data = [[NSData alloc] initWithBytesNoCopy:(void *)bytes length:length
        deallocator:^(void *p, NSUInteger n) { (void)p; (void)n; keepAlive(); }];
    delegate.image = ^UIImage *{
        UIImage *image = [UIImage imageWithData:data];
        if (!image.CGImage) return nil;
        return [UIImage imageWithCGImage:image.CGImage scale:image.scale orientation:image.imageOrientation];
    };
    install(view, delegate, NO);
}
