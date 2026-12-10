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

import type { UiDesktopCapability } from '../../../../packages/plugin-sdk/src/workbench.js';

export type LeasePermissionGrant = 'accessibility' | 'input_monitoring' | 'screen_recording';

export const MACOS_CAPABILITY_REQUIRED_GRANTS: Record<
  UiDesktopCapability,
  readonly LeasePermissionGrant[]
> = {
  // Active CGEventTap (kCGEventTapOptionDefault) intercepts and posts global
  // keystrokes, so macOS requires both Accessibility and Input Monitoring.
  keyMapping: ['accessibility', 'input_monitoring'],
  // Menu bar item control only requires Accessibility; Screen Recording is
  // deferred to on-demand icon preview flows.
  menuBarItems: ['accessibility'],
};

/**
 * Returns whether a privileged desktop capability is supported on the given OS.
 * Windows intentionally enables only `keyMapping` and keeps macOS-only
 * capabilities like `menuBarItems` unsupported.
 */
export function isDesktopCapabilitySupportedOnOs(
  capability: UiDesktopCapability,
  os: string,
): boolean {
  if (os === 'macos') {
    return capability === 'keyMapping' || capability === 'menuBarItems';
  }
  if (os === 'windows') {
    return capability === 'keyMapping';
  }
  return false;
}

/**
 * Returns OS-level prerequisite permission grants required before granting a
 * lease on the given OS. Windows `keyMapping` uses a user-mode low-level
 * keyboard hook and requires explicit user confirmation without macOS-style
 * Accessibility / Input Monitoring grants.
 */
export function requiredGrantsForDesktopCapability(
  capability: UiDesktopCapability,
  os: string,
): readonly LeasePermissionGrant[] {
  if (os === 'macos') {
    return MACOS_CAPABILITY_REQUIRED_GRANTS[capability];
  }
  return [];
}

export function requiresOsPermissionGrants(
  requiredGrants: readonly LeasePermissionGrant[],
): boolean {
  return requiredGrants.length > 0;
}
