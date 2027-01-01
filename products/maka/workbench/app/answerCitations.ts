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

import type { Row } from './history.ts';

export type AnswerSource = {
  key: string;
  title: string;
  url?: string;
  site?: string;
};
export type InlineCitation = {
  source: AnswerSource;
  anchor: NonNullable<Row['citationAnchor']>;
};

export function answerSource(
  row: Pick<Row, 'citation' | 'text' | 'modelPart' | 'runId'>,
  rowId: string,
): AnswerSource | undefined {
  const citation = row.citation;
  if (!citation) return row.text ? { key: rowId, title: row.text } : undefined;
  if (citation.kind === 'document') {
    return {
      key:
        citation.documentIndex != null && row.modelPart
          ? JSON.stringify([
              'document',
              row.runId,
              row.modelPart.stepId,
              row.modelPart.attemptId,
              citation.documentIndex,
            ])
          : rowId,
      title: citation.filename ? `${citation.title} (${citation.filename})` : citation.title,
    };
  }
  return urlSource(citation.url, citation.title);
}

export function urlSource(target: string, label?: string | null): AnswerSource {
  const title = label || target;
  const url = URL.parse(target);
  return url?.protocol === 'https:' || url?.protocol === 'http:'
    ? { key: target, title, url: target, site: url.hostname.replace(/^www\./i, '') }
    : { key: target, title };
}

export { citationOffsets } from './citationOffsets.ts';
