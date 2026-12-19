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

export const QUICK_LAUNCHER_WIDTH = 680;
export const QUICK_LAUNCHER_DEFAULT_HEIGHT = 400;
export const QUICK_LAUNCHER_MAX_HEIGHT = 560;
export const QUICK_LAUNCHER_MAX_LIST_HEIGHT = 360;
export const QUICK_LAUNCHER_PREVIEW_TEXT_WITH_IMAGE_MAX_HEIGHT = 48;

export function quickLauncherWindowBounds() {
  return {
    defaultSize: { width: QUICK_LAUNCHER_WIDTH, height: QUICK_LAUNCHER_DEFAULT_HEIGHT },
    maxSize: { width: QUICK_LAUNCHER_WIDTH, height: QUICK_LAUNCHER_MAX_HEIGHT },
  } as const;
}

export function quickLauncherSplitRowLayout(options: {
  readonly hasPreview: boolean;
  readonly menuOpen: boolean;
  readonly actionCount: number;
  readonly groupDividerCount: number;
  readonly menuRowMinHeight: number;
}) {
  if (options.hasPreview) {
    return {
      flexDirection: 'row' as const,
      height: QUICK_LAUNCHER_MAX_LIST_HEIGHT,
      overflow: 'hidden' as const,
    };
  }
  return {
    flexDirection: 'column' as const,
    minHeight: options.menuOpen
      ? Math.min(
          QUICK_LAUNCHER_MAX_LIST_HEIGHT,
          Math.max(1, options.actionCount) * options.menuRowMinHeight +
            64 +
            options.groupDividerCount * 9,
        )
      : 0,
  };
}

export function quickPreviewTextScrollStyle(hasImage: boolean) {
  return hasImage
    ? ({
        maxHeight: QUICK_LAUNCHER_PREVIEW_TEXT_WITH_IMAGE_MAX_HEIGHT,
        flexShrink: 0,
      } as const)
    : ({ flex: 1, minHeight: 0 } as const);
}
