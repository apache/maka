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

import { cleanup, computed, effect, signal, untracked } from 'nsh';
import {
  createRequestContextController,
  locatorKey,
  type RequestContextExportSnapshot,
  type RequestContextLocator,
  type RequestContextQueryResponse,
  type RequestContextReader,
} from './requestContextCore';

export {
  locatorKey,
  type RequestContextExportSnapshot,
  type RequestContextQueryResponse,
  type RequestContextReader,
};

export function createRequestContextStore(props: {
  active(): boolean;
  locator(): RequestContextLocator | null;
  read: RequestContextReader;
}) {
  const version = signal(0);
  const controller = createRequestContextController({
    read: props.read,
    onChange: () => {
      version.set(untracked(version) + 1);
    },
  });

  cleanup(() => {
    controller.dispose();
  });

  effect(() => {
    controller.syncTarget(props.active(), props.locator());
  });

  const readState = <T>(selector: () => T): T => {
    version();
    return selector();
  };

  // Memoize target identity so pagination/error updates do not re-fire target-scoped effects.
  const currentKey = computed<string | null>(() => readState(controller.currentKey));
  const readyTargetKey = computed<string | null>(() => {
    version();
    return controller.overview() ? controller.currentKey() : null;
  });

  return {
    currentKey: () => currentKey(),
    readyTargetKey: () => readyTargetKey(),
    loading: () => readState(controller.loading),
    loadingMoreMessages: () => readState(controller.loadingMoreMessages),
    loadingTools: () => readState(controller.loadingTools),
    error: () => readState(controller.error),
    overview: () => readState(controller.overview),
    cachedOverviewFor: (locator: RequestContextLocator | null | undefined) => {
      version();
      return controller.cachedOverviewFor(locator);
    },
    messages: () => readState(controller.messages),
    messagesTotalCount: () => readState(controller.messagesTotalCount),
    messagesNextCursor: () => readState(controller.messagesNextCursor),
    tools: () => readState(controller.tools),
    toolsTotalCount: () => readState(controller.toolsTotalCount),
    toolsNextCursor: () => readState(controller.toolsNextCursor),
    retry: controller.retry,
    loadMoreMessages: controller.loadMoreMessages,
    ensureToolsLoaded: controller.ensureToolsLoaded,
    loadMoreTools: controller.loadMoreTools,
    ensureAllToolsForExport: controller.ensureAllToolsForExport,
    prepareExportSnapshot: controller.prepareExportSnapshot,
  };
}

export type RequestContextStore = ReturnType<typeof createRequestContextStore>;
