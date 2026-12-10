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

export const APPLICATION_REFRESH_TTL_MS = 2_000;

export interface InstalledApplicationEntry {
  readonly path: string;
  readonly localizedName?: string | null | undefined;
}

export function applicationFileName(path: string): string {
  const slash = path.lastIndexOf('/');
  const base = slash >= 0 ? path.slice(slash + 1) : path;
  return base.toLowerCase().endsWith('.app') ? base.slice(0, -'.app'.length) : base;
}

export function applicationDisplayName(app: InstalledApplicationEntry): string {
  const localized = app.localizedName?.trim();
  return localized ? localized : applicationFileName(app.path);
}

export function applicationSearchTerms(app: InstalledApplicationEntry): readonly string[] {
  const fileName = applicationFileName(app.path);
  const localized = app.localizedName?.trim();
  if (!localized) return [fileName];
  if (localized.toLowerCase() === fileName.toLowerCase()) return [localized];
  return [localized, fileName];
}

export interface ApplicationListRefresherOptions<T> {
  readonly load: () => Promise<T>;
  readonly onData: (data: T) => void;
  readonly onError: (error: unknown) => void;
  readonly ttlMs?: number;
  readonly now?: () => number;
}

export interface ApplicationListRefresher {
  refresh(options?: { readonly force?: boolean }): boolean;
  dispose(): void;
}

export function createApplicationListRefresher<T>(
  options: ApplicationListRefresherOptions<T>,
): ApplicationListRefresher {
  const ttlMs = options.ttlMs ?? APPLICATION_REFRESH_TTL_MS;
  const now = options.now ?? Date.now;
  let alive = true;
  let requestId = 0;
  let inFlightId: number | null = null;
  let lastSucceededAt: number | null = null;

  return {
    refresh(refreshOptions) {
      if (!alive) return false;
      const force = refreshOptions?.force === true;
      if (!force) {
        if (inFlightId !== null) return false;
        if (lastSucceededAt !== null && now() - lastSucceededAt < ttlMs) return false;
      }

      const id = ++requestId;
      inFlightId = id;

      let task: Promise<T>;
      try {
        task = options.load();
      } catch (error) {
        if (inFlightId === id) inFlightId = null;
        if (alive && id === requestId) options.onError(error);
        return true;
      }

      void task.then(
        (data) => {
          if (inFlightId === id) inFlightId = null;
          // Discard completions from unmounted views or superseded requests so stale scans
          // cannot overwrite newer lists or reset the throttle timestamp.
          if (!alive || id !== requestId) return;
          lastSucceededAt = now();
          options.onData(data);
        },
        (error) => {
          if (inFlightId === id) inFlightId = null;
          if (!alive || id !== requestId) return;
          options.onError(error);
        },
      );
      return true;
    },
    dispose() {
      alive = false;
      inFlightId = null;
    },
  };
}
