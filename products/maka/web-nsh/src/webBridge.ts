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

import { host as nshHost, UrlScheme } from 'nsh';

export interface PickedBrowserFile {
  name: string;
  mimeType: string;
  bytes: number;
  dataBase64: string;
}

function canCall(): boolean {
  try {
    return typeof nshHost?.call === 'function' && nshHost.available();
  } catch {
    return false;
  }
}

export async function pickBrowserFiles(options?: {
  multiple?: boolean;
  accept?: string;
}): Promise<PickedBrowserFile[]> {
  if (!canCall()) return [];
  const files = await nshHost.call('pickFiles', options ?? {});
  return Array.isArray(files) ? (files as unknown as PickedBrowserFile[]) : [];
}

export async function openBrowserUrl(url: string): Promise<void> {
  if (!canCall()) return;
  await nshHost.call('openBrowser', { url });
}

export async function browserStorageGet(key: string, session = false): Promise<string | null> {
  if (!canCall()) throw new Error('Browser storage is unavailable.');
  const val = await nshHost.call('storageGet', { key, session });
  return typeof val === 'string' ? val : null;
}

export async function browserStorageSet(
  key: string,
  value: string,
  session = false,
): Promise<void> {
  if (!canCall()) throw new Error('Browser storage is unavailable.');
  const ok = await nshHost.call('storageSet', { key, value, session });
  if (ok === false) throw new Error('Could not write to browser storage.');
}

export async function browserStorageRemove(key: string, session = false): Promise<void> {
  if (!canCall()) throw new Error('Browser storage is unavailable.');
  const ok = await nshHost.call('storageRemove', { key, session });
  if (ok === false) throw new Error('Could not remove item from browser storage.');
}

export async function copyBrowserText(text: string): Promise<boolean> {
  if (!canCall()) return false;
  try {
    return Boolean(await nshHost.call('copyText', { text }));
  } catch {
    return false;
  }
}

export async function getServerOrigin(): Promise<string> {
  if (!canCall()) return '';
  const origin = await nshHost.call('serverOrigin', {});
  return typeof origin === 'string' ? origin : '';
}

export async function getBrowserLocale(): Promise<string> {
  if (!canCall()) return 'en';
  const locale = await nshHost.call('systemLocale', {});
  return typeof locale === 'string' && locale ? locale : 'en';
}

export async function getBrowserHash(): Promise<string> {
  if (!canCall()) return '';
  const hash = await nshHost.call('hashGet', {});
  return typeof hash === 'string' ? hash : '';
}

export async function setBrowserHash(hash: string): Promise<void> {
  if (!canCall()) return;
  await nshHost.call('hashSet', { hash });
}

export async function replaceBrowserHash(
  hash: string,
  options?: { history?: 'push' },
): Promise<void> {
  if (!canCall()) return;
  // UrlScheme commits history on a later task, so an awaited replace must use the host call.
  if (!options?.history) {
    await nshHost.call('hashReplace', { hash });
    return;
  }
  const current = UrlScheme.url();
  if (!current) {
    await nshHost.call('hashReplace', { hash });
    return;
  }
  const url = new URL(current);
  url.hash = hash;
  UrlScheme.setUrl(url.href, { history: options.history });
}

export function onBrowserEvent(event: string, listener: (payload: unknown) => void): () => void {
  if (!canCall()) return () => {};
  return nshHost.on(event, listener);
}
