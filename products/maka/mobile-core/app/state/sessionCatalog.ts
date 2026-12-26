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

import { hostQuery, type AgentSessionPage } from '../bridge';
import {
  catalogHead,
  catalogInput,
  catalogPages,
  catalogRetry,
  type CatalogScope,
  type CatalogFilter,
  type CatalogWindow,
} from './sessionCatalogCore';

export {
  catalogHead,
  catalogInput,
  type CatalogFilter,
  type CatalogWindow,
} from './sessionCatalogCore';

export function listSessionPage(rootId: string, filter: CatalogFilter, scope?: CatalogScope) {
  return hostQuery<AgentSessionPage>(
    'agent',
    'list',
    catalogInput(filter, undefined, scope),
    rootId,
  );
}

function nextSessionPage(
  rootId: string,
  filter: CatalogFilter,
  revision: string,
  cursor: string,
  scope?: CatalogScope,
) {
  return hostQuery<AgentSessionPage>(
    'agent',
    'list',
    catalogInput(filter, { kind: 'after', revision, cursor }, scope),
    rootId,
  );
}

type CatalogStart =
  | { kind: 'head'; page?: AgentSessionPage }
  | { kind: 'extend'; window: CatalogWindow };

export async function readCatalog(
  rootId: string,
  filter: CatalogFilter,
  current: () => boolean,
  start: CatalogStart,
  scope?: CatalogScope,
): Promise<CatalogWindow | undefined> {
  for (let attempt = 0; ; attempt++) {
    try {
      const head =
        start.kind === 'extend'
          ? start.window
          : (start.page ?? (await listSessionPage(rootId, filter, scope)));
      if (!current()) return;
      const revision = head.revision;
      const pages = catalogPages(
        head,
        start.kind,
        start.kind === 'extend' ? start.window.seen : undefined,
      );
      while (pages.cursor !== null) {
        const next = await nextSessionPage(rootId, filter, revision, pages.cursor, scope);
        if (!current()) return;
        pages.next(next);
      }
      return pages.result();
    } catch (cause) {
      if (!current()) return;
      const retry = catalogRetry(cause, attempt, start.kind);
      if (retry === 'throw') throw cause;
      // A new push can supersede this retry; never stitch two revisions together.
      if (retry === 'refresh') {
        const page = await listSessionPage(rootId, filter, scope);
        return current() ? catalogHead(page) : undefined;
      }
      start = { kind: 'head' };
    }
  }
}
