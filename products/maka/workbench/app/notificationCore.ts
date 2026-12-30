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

import { resolveBakaDisplayName } from './bakaAppearance.ts';
import { formatNotificationPreview } from './notificationPreview.ts';

export type NotificationSessionTitleLike = {
  readonly id: string;
  readonly title?: string | null;
  readonly parentSessionId?: string | null;
  readonly parentTitle?: string | null;
  readonly branch?: { readonly sessionId: string; readonly side?: boolean } | null;
};

export function resolveNotificationBakaTitle(
  customName: string | null | undefined,
  fallback: string,
): string {
  return resolveBakaDisplayName(customName, fallback);
}

export function formatBakaOutboxNotification(
  preview: string | null | undefined,
  options: {
    readonly bakaName?: string | null;
    readonly defaultBakaName: string;
    readonly fallbackBody: string;
  },
): { title: string; body: string } {
  return {
    title: resolveNotificationBakaTitle(options.bakaName, options.defaultBakaName),
    body: formatNotificationPreview(preview) ?? options.fallbackBody,
  };
}

export function resolveNotificationSessionTitle(
  session: NotificationSessionTitleLike,
  options: {
    readonly byId: ReadonlyMap<string, Pick<NotificationSessionTitleLike, 'title'>> | null;
    readonly untitledTitle: string;
    readonly bakaSessionId?: string | null;
    readonly bakaTitle: string;
  },
): string {
  if (options.bakaSessionId && session.id === options.bakaSessionId) {
    return options.bakaTitle;
  }
  const base = session.title || options.untitledTitle;
  const parentIsBaka =
    Boolean(options.bakaSessionId) &&
    (session.parentSessionId === options.bakaSessionId ||
      Boolean(session.branch?.side && session.branch.sessionId === options.bakaSessionId));
  const parent = parentIsBaka
    ? options.bakaTitle
    : session.parentTitle?.trim() ||
      (session.branch?.side
        ? options.byId?.get(session.branch.sessionId)?.title?.trim()
        : undefined);
  return parent ? `${parent} › ${base}` : base;
}
