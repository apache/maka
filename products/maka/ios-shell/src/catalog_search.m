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

@interface MakaCatalogSearch : UIView <UISearchResultsUpdating, UISearchControllerDelegate>
@property(nonatomic, strong) UISearchController *search;
@property(nonatomic, weak) UIViewController *page;
@property(nonatomic) BOOL definedContext;
@property(nonatomic) BOOL hidSearch;
@property(nonatomic) UINavigationItemSearchBarPlacement placement API_AVAILABLE(ios(16.0));
@property(nonatomic, copy) void (^changed)(NSString *);
@property(nonatomic, copy) NSString *host;
@property(nonatomic, copy) NSString *project;
@end

@implementation MakaCatalogSearch

- (void)didMoveToWindow {
    [super didMoveToWindow];
    // A push can remove the page's view from the window without unmounting it.
    if (!self.window || self.page) return;
    UIResponder *owner = self.nextResponder;
    while (owner && ![owner isKindOfClass:UIViewController.class]) owner = owner.nextResponder;
    UIViewController *page = (UIViewController *)owner;
    UINavigationItem *item = page.navigationItem;
    if (!item || item.searchController) return;
    self.page = page;
    self.definedContext = page.definesPresentationContext;
    self.hidSearch = item.hidesSearchBarWhenScrolling;
    page.definesPresentationContext = YES;
    if (@available(iOS 16, *)) {
        self.placement = item.preferredSearchBarPlacement;
        item.preferredSearchBarPlacement = UINavigationItemSearchBarPlacementStacked;
    }
    item.hidesSearchBarWhenScrolling = YES;
    item.searchController = self.search;
}

- (void)didPresentSearchController:(UISearchController *)controller {
    [controller.searchBar.searchTextField becomeFirstResponder];
    controller.delegate = nil;
}

- (void)updateSearchResultsForSearchController:(UISearchController *)controller {
    self.changed(controller.searchBar.text ?: @"");
}

- (void)updateTokens {
    NSMutableArray *tokens = [NSMutableArray array];
    if (self.host.length)
        [tokens addObject:[UISearchToken tokenWithIcon:[UIImage systemImageNamed:@"desktopcomputer"]
                                                 text:self.host]];
    if (self.project.length)
        [tokens addObject:[UISearchToken tokenWithIcon:[UIImage systemImageNamed:@"folder"]
                                                 text:self.project]];
    self.search.searchBar.searchTextField.tokens = tokens;
}

@end

MakaCatalogSearch *maka_catalog_search_new(void (^changed)(NSString *)) NS_RETURNS_RETAINED {
    MakaCatalogSearch *view = [MakaCatalogSearch new];
    view.userInteractionEnabled = NO;
    view.changed = changed;
    UISearchController *search = [[UISearchController alloc] initWithSearchResultsController:nil];
    view.search = search;
    search.obscuresBackgroundDuringPresentation = NO;
    search.hidesNavigationBarDuringPresentation = NO;
    UISearchTextField *field = search.searchBar.searchTextField;
    field.allowsCopyingTokens = NO;
    field.allowsDeletingTokens = NO;
    field.autocorrectionType = UITextAutocorrectionTypeNo;
    field.autocapitalizationType = UITextAutocapitalizationTypeNone;
    search.searchResultsUpdater = view;
    return view;
}

void maka_catalog_search_set(MakaCatalogSearch *view, NSString *name, NSString *value) {
    UISearchBar *bar = view.search.searchBar;
    if ([name isEqualToString:@"initialQuery"]) {
        bar.text = value;
    } else if ([name isEqualToString:@"placeholder"]) {
        bar.placeholder = value;
        bar.searchTextField.accessibilityLabel = value;
    } else if ([name isEqualToString:@"host"]) {
        view.host = value;
        [view updateTokens];
    } else if ([name isEqualToString:@"project"]) {
        view.project = value;
        [view updateTokens];
    }
}

void maka_catalog_search_focus(MakaCatalogSearch *view) {
    UIViewController *page = view.page;
    if (!view.window.isKeyWindow || page.navigationItem.searchController != view.search ||
        (page.navigationController && page.navigationController.topViewController != page) ||
        (page.presentedViewController && page.presentedViewController != view.search)) return;

    if (view.search.active) {
        [view.search.searchBar.searchTextField becomeFirstResponder];
    } else {
        // The stacked search field may still be offscreen until presentation completes.
        view.search.delegate = view;
        view.search.active = YES;
    }
}

void maka_catalog_search_detach(MakaCatalogSearch *view) {
    view.search.delegate = nil;
    view.search.searchResultsUpdater = nil;
    UIViewController *page = view.page;
    UINavigationItem *item = page.navigationItem;
    if (item.searchController != view.search) return;
    view.search.active = NO;
    item.searchController = nil;
    item.hidesSearchBarWhenScrolling = view.hidSearch;
    if (@available(iOS 16, *)) item.preferredSearchBarPlacement = view.placement;
    page.definesPresentationContext = view.definedContext;
}
