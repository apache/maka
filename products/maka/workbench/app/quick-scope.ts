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

import { entryMatch } from './quick-commands.ts';

type EntryScopeCandidate<T = unknown> = {
  readonly key: string;
  readonly alias?: string | undefined;
  readonly keywords: readonly string[];
  readonly scopeable: boolean;
  readonly item: T;
};

type InlineScopeCandidate<T = unknown> = {
  readonly key: string;
  readonly alias?: string | undefined;
  readonly triggers?: readonly string[] | undefined;
  readonly item: T;
};

type ScopePrefixMatch<E, I> =
  | { readonly kind: 'entry'; readonly candidate: EntryScopeCandidate<E>; readonly rest: string }
  | { readonly kind: 'inline'; readonly candidate: InlineScopeCandidate<I>; readonly rest: string };

export function isEntryScopeable(entry: {
  readonly run?: (() => void) | undefined;
  readonly scopeable?: boolean | undefined;
}): boolean {
  return entry.run === undefined || entry.scopeable === true;
}

/**
 * Effective keywords for an inline scope: an explicit `alias` replaces `triggers`
 * so `input.query()` always receives the active trigger prefix.
 */
export function inlineScopeKeywords(scope: {
  readonly alias?: string | undefined;
  readonly triggers?: readonly string[] | undefined;
}): readonly string[] {
  const alias = scope.alias?.trim();
  if (alias) return [alias];
  return scope.triggers ?? [];
}

/**
 * Resolves `<word> <rest>` into a scope transition with deterministic precedence:
 * 1. User-configured plugin entry alias
 * 2. Explicit inline scope alias (replaces that scope's default triggers)
 * 3. Built-in plugin entry keyword
 * 4. Inline scope default trigger (only for inline scopes without an explicit alias)
 */
export function matchScopePrefix<E, I>(
  value: string,
  entries: readonly EntryScopeCandidate<E>[],
  inlineScopes: readonly InlineScopeCandidate<I>[],
): ScopePrefixMatch<E, I> | null {
  const prefix = /^\s*(\S+)\s([\s\S]*)$/u.exec(value);
  if (!prefix) return null;
  const word = prefix[1]!.toLowerCase();
  const rest = prefix[2]!;

  const scopeableEntries = entries.filter((candidate) => candidate.scopeable);

  const byEntryAlias = scopeableEntries.find(
    (candidate) => candidate.alias !== undefined && candidate.alias.toLowerCase() === word,
  );
  if (byEntryAlias) return { kind: 'entry', candidate: byEntryAlias, rest };

  const byInlineAlias = inlineScopes.find((candidate) => {
    const alias = candidate.alias?.trim();
    return alias !== undefined && alias !== '' && alias.toLowerCase() === word;
  });
  if (byInlineAlias) return { kind: 'inline', candidate: byInlineAlias, rest };

  const byEntryKeyword = scopeableEntries.find(
    (candidate) => entryMatch(word, undefined, candidate.keywords) !== null,
  );
  if (byEntryKeyword) return { kind: 'entry', candidate: byEntryKeyword, rest };

  const byInlineTrigger = inlineScopes.find(
    (candidate) =>
      !candidate.alias?.trim() &&
      (candidate.triggers ?? []).some((trigger) => trigger.toLowerCase() === word),
  );
  if (byInlineTrigger) return { kind: 'inline', candidate: byInlineTrigger, rest };

  return null;
}
