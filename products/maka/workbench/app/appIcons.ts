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

import { host } from 'maka/host';
import { platform, signal, Storage } from 'nsh';

export type IconMode = 'light' | 'dark';
type Choices = { light: string; dark?: string };
const key = 'appearance-app-icons';
const defaults: Choices = { light: 'sky' };
export const supportsAppIcon =
  (platform.os === 'macos' || platform.os === 'windows') &&
  platform.desktop &&
  platform.idiom !== 'terminal';
// Only platforms that render the top chrome bar display `appIcons.preview()`.
// Avoid scanning/encoding every icon on macOS startup when nothing reads the preview.
const syncsPreview = supportsAppIcon && platform.os !== 'macos';

function createAppIcons() {
  const choices = signal<Choices>(defaults);
  const problem = signal('');
  const preview = signal<string | null>(null);
  const previews = new Map<string, string>();
  let restored = false;
  let mode: IconMode = 'light';
  let applied: string | undefined;
  let tail = Promise.resolve();
  const run = (action: () => Promise<void>) => {
    const task = tail.then(action);
    tail = task.catch((error) => problem.set(String(error)));
    return task;
  };
  async function syncPreview(id: string) {
    if (!syncsPreview || typeof host.listAppIcons !== 'function') return;
    if (!previews.has(id)) {
      try {
        const list = await host.listAppIcons();
        previews.clear();
        for (const item of list) previews.set(item.id, item.preview);
      } catch {
        return;
      }
    }
    preview.set(previews.get(id) ?? null);
  }
  async function restore() {
    if (restored) return;
    const saved = await Storage.getItem(key);
    if (saved !== null) {
      let value;
      try {
        value = JSON.parse(saved);
      } catch (error) {
        if (!(error instanceof SyntaxError)) throw error;
        // Keep the shipped icon until a selection replaces the damaged preference.
      }
      if (
        typeof value?.light === 'string' &&
        (value.dark === undefined || typeof value.dark === 'string')
      )
        choices.set(value);
    }
    restored = true;
  }
  async function apply(value: Choices) {
    const id = value[mode] ?? value.light;
    if (applied === id) {
      if (preview() === null) await syncPreview(id);
      return;
    }
    try {
      await host.applyAppIcon({ id });
      applied = id;
      await syncPreview(id);
    } catch (error) {
      if (!id.startsWith('custom:') || id === defaults.light) throw error;
      if (applied !== defaults.light) {
        await host.applyAppIcon({ id: defaults.light });
        applied = defaults.light;
      }
      await syncPreview(defaults.light);
    }
  }
  async function save(next: Choices) {
    await apply(next);
    try {
      await Storage.setItem(key, JSON.stringify(next));
    } catch (error) {
      await apply(choices());
      throw error;
    }
    choices.set(next);
    problem.set('');
  }
  return {
    choices,
    problem,
    preview,
    follow(next: IconMode) {
      mode = next;
      run(async () => {
        await restore();
        await apply(choices());
        problem.set('');
      });
      return tail;
    },
    split(enabled: boolean) {
      return run(async () => {
        await restore();
        await save(enabled ? { ...choices(), dark: 'ink' } : { light: choices().light });
      });
    },
    choose(target: IconMode, id: string) {
      return run(async () => {
        await restore();
        const current = choices();
        await save({ ...current, [current.dark === undefined ? 'light' : target]: id });
      });
    },
    remove(id: string) {
      return run(async () => {
        await restore();
        const current = choices();
        if (current.light === id || current.dark === id) {
          const light = current.light === id ? defaults.light : current.light;
          await save(current.dark === id ? { light } : { ...current, light });
        }
        await host.removeAppIcon({ id });
        previews.delete(id);
        problem.set('');
      });
    },
  };
}

const owner = Symbol.for('maka.appIcons');
const shared = globalThis as { [owner]?: ReturnType<typeof createAppIcons> };
export const appIcons = (shared[owner] ??= createAppIcons());
