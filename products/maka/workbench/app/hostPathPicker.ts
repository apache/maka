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

import { host as nativeShell, platform } from 'nsh';
import { FileDialog, isAvailable as desktopAvailable, type FileFilter } from 'nsh/desktop';
import type { Host } from './host';

type HostPickerScope = Pick<Host, 'localFolderPicker' | 'wslDistro'>;

export function canPickHostFolder(host: HostPickerScope): boolean {
  return platform.idiom === 'desktop' && desktopAvailable && host.localFolderPicker;
}

export function canPickHostFile(host: HostPickerScope): boolean {
  return canPickHostFolder(host) && !host.wslDistro;
}

export async function pickHostFolder(host: HostPickerScope): Promise<string | null> {
  if (!canPickHostFolder(host)) return null;
  const params = host.wslDistro ? { wslDistro: host.wslDistro } : {};
  return (await nativeShell.call('workspace.chooseFolder', params, {
    timeout: 0,
  })) as string | null;
}

export async function pickHostFile(
  host: HostPickerScope,
  filters: FileFilter[],
): Promise<string | null> {
  if (!canPickHostFile(host)) return null;
  return FileDialog.openFile({ filters });
}
