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

import { host as shell } from 'nsh';
import { ownTitleBar } from './chrome';

export type NativeFolderPickerTarget = {
  readonly localFolderPicker?: boolean;
  readonly hostFs?: boolean;
  readonly wslDistro?: string | null;
};

let nativePickInFlight = false;

export function canUseNativeFolderPicker(target?: NativeFolderPickerTarget | null): boolean {
  if (!ownTitleBar || !target) return false;
  if (target.hostFs !== undefined) return target.hostFs;
  return target.localFolderPicker !== false;
}

export async function chooseNativeFolder(wslDistro?: string | null): Promise<string | null> {
  if (nativePickInFlight) return null;
  nativePickInFlight = true;
  const folderParams = wslDistro ? { wslDistro } : {};
  try {
    return (await shell.call('workspace.chooseFolder', folderParams, { timeout: 0 })) as
      | string
      | null;
  } finally {
    nativePickInFlight = false;
  }
}
