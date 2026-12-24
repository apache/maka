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

export interface PermissionTarget {
  readonly os: string;
  readonly idiom: string;
}

export const hasSystemPermissionsPage = (target: PermissionTarget) =>
  target.os === 'macos' && target.idiom !== 'terminal';

export const offersSystemPermissions = (
  row: { readonly kind: string; readonly permissionDenied?: boolean },
  target: PermissionTarget,
  canOpen: boolean,
) =>
  row.kind === 'failed' &&
  row.permissionDenied === true &&
  canOpen &&
  hasSystemPermissionsPage(target);

/** Settings live in the main window, so the launcher window has to give way first. */
export async function revealFromLauncher(
  launcher: { opened(): boolean; close(): Promise<boolean> },
  reveal: () => void,
): Promise<void> {
  if (launcher.opened() && !(await launcher.close())) return;
  reveal();
}
