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

export function formatReplyFooterMeta(parts: readonly (string | null | undefined)[]): string {
  return parts
    .map((part) => part?.trim() ?? '')
    .filter(Boolean)
    .join(' · ');
}

export function shouldShowReplyFooterTimestamp(options: {
  replyActions: boolean;
  quickDetails: boolean;
  compactFinalFooter: boolean;
}): boolean {
  return !options.compactFinalFooter && (options.replyActions || options.quickDetails);
}

export interface BotReplyFooterVisibility {
  readonly showFooter: boolean;
  readonly showActions: boolean;
  readonly showTimestamp: boolean;
  readonly usesCompactActionInset: boolean;
}

export function botReplyFooterVisibility(options: {
  hasText: boolean;
  hasAttachments: boolean;
  hasDiscoveryAction: boolean;
  hasTimestamp: boolean;
}): BotReplyFooterVisibility {
  const showActions = options.hasText;
  const hasContent = options.hasText || options.hasAttachments || options.hasDiscoveryAction;
  const showTimestamp = hasContent && options.hasTimestamp;
  return {
    showFooter: showActions || showTimestamp,
    showActions,
    showTimestamp,
    usesCompactActionInset: showActions,
  };
}
