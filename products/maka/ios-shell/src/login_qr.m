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
#import <CoreImage/CoreImage.h>
#include <stdbool.h>

UIView *maka_login_qr(void) NS_RETURNS_RETAINED {
    UIImageView *view = [UIImageView new];
    view.backgroundColor = UIColor.whiteColor;
    view.contentMode = UIViewContentModeScaleAspectFit;
    view.layer.magnificationFilter = kCAFilterNearest;
    view.layer.minificationFilter = kCAFilterNearest;
    return view;
}

bool maka_login_qr_set(UIImageView *view, NSString *content) {
    view.image = nil;
    if (!content.length) return true;
    NSString *prefix = @"data:image/png;base64,";
    if ([content hasPrefix:prefix] && content.length <= 524288) {
        NSData *png = [[NSData alloc] initWithBase64EncodedString:[content substringFromIndex:prefix.length] options:0];
        if (png.length < 24 || memcmp(png.bytes, "\x89PNG\r\n\x1a\n", 8)) return false;
        UIImage *image = [UIImage imageWithData:png];
        if (!image || image.size.width > 2048 || image.size.height > 2048) return false;
        view.image = image;
    } else if ([content.lowercaseString hasPrefix:@"https://"] && content.length <= 2048) {
        CIFilter *filter = [CIFilter filterWithName:@"CIQRCodeGenerator"];
        [filter setValue:[content dataUsingEncoding:NSUTF8StringEncoding] forKey:@"inputMessage"];
        [filter setValue:@"L" forKey:@"inputCorrectionLevel"];
        CIImage *qr = filter.outputImage;
        if (!qr) return false;
        CIContext *context = [CIContext contextWithOptions:@{kCIContextCacheIntermediates: @NO}];
        CGImageRef image = [context createCGImage:qr fromRect:qr.extent];
        if (!image) return false;
        view.image = [UIImage imageWithCGImage:image];
        CGImageRelease(image);
    }
    return view.image != nil;
}
