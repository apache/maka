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

import { hasTextPrefix, type Row } from './history.ts';
import { hasComposerToken, skillTextGroups } from './skillTokenText.ts';

export const MULTILINE_OR_IMAGE_MARKDOWN_RE = /[\r\n]|!\[/;
export const LINE_START_MARKDOWN_RE = /^(?: {4}|\t)|^\s*(?:[-+=]|\d+[.)])/;
export const INLINE_MARKDOWN_RE = /[#*_~`\[\]<>\\&@$]|https?:|maka:\/\/room-invite\/|www\./i;

export function userMessagePresentation(row: Row) {
  const prefix = hasTextPrefix(row);
  if (prefix && MULTILINE_OR_IMAGE_MARKDOWN_RE.test(row.text)) return { kind: 'markdown' as const };
  const groups = skillTextGroups(row.fragments ?? [{ offset: 0, text: row.text }]);
  if (groups.some(hasComposerToken)) return { kind: 'tokens' as const, groups };
  // Plain messages can keep their intrinsic bubble width. A block renderer
  // needs a width up front and owns parsing the possible syntax.
  if (prefix && (LINE_START_MARKDOWN_RE.test(row.text) || INLINE_MARKDOWN_RE.test(row.text)))
    return { kind: 'markdown' as const };
  return { kind: 'plain' as const };
}
