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

export type SearchDestination = {
  page: string;
  id: string | null;
  title: string;
  group: string;
  keywords: readonly string[];
};

/** Resolves an exact contribution route first, then falls back to matching by page id across plugins. */
export function resolveSettingsPage<T extends { readonly id: string }>(
  pages: readonly T[],
  requested: { readonly id: string } | null | undefined,
  matches: (page: T) => boolean,
): T | undefined {
  if (!requested) return undefined;
  return pages.find(matches) ?? pages.find((item) => item.id === requested.id);
}

export function filterSettings<
  T extends { title: string; group?: string; keywords: readonly string[] },
>(rows: readonly T[], query: string) {
  const terms = query.toLowerCase().trim().split(/\s+/);
  return rows.filter((row) => {
    const text = [row.title, row.group, ...row.keywords].join(' ').toLowerCase();
    return terms.every((term) => text.includes(term));
  });
}
