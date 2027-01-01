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

type Anchor = { kind: 'block_end' } | { kind: 'range'; start: number; end: number };

export function citationOffsets<C extends { source: { key: string }; anchor: Anchor }>(
  text: string,
  citations: readonly C[],
  totalBytes: number | undefined,
) {
  type S = C['source'];
  const ranges = new Map<number, C[]>();
  const blockEnds: C[] = [];
  for (const citation of citations) {
    const a = citation.anchor;
    if (a.kind === 'block_end') blockEnds.push(citation);
    else if (
      Number.isInteger(a.start) &&
      Number.isInteger(a.end) &&
      a.start >= 0 &&
      a.end > a.start
    ) {
      const entries = ranges.get(a.end) ?? [];
      entries.push(citation);
      ranges.set(a.end, entries);
    }
  }
  const markers = new Map<number, Map<string, S>>();
  const insert = (at: number, group: C[]) => {
    if (!at || !group.length) return;
    const sources = markers.get(at) ?? new Map<string, S>();
    for (const { source } of group) sources.set(source.key, source);
    markers.set(at, sources);
  };
  let points = 0;
  let bytes = 0;
  let lastContent = 0;
  for (const ch of text) {
    const point = ch.codePointAt(0)!;
    bytes += point < 0x80 ? 1 : point < 0x800 ? 2 : point < 0x10000 ? 3 : 4;
    if (!/\s/u.test(ch)) lastContent = bytes;
    const group = ranges.get(++points);
    if (group) insert(lastContent, group);
  }
  if (totalBytes === undefined || totalBytes === bytes) insert(lastContent, blockEnds);
  return [...markers].flatMap(([byte, sources]) =>
    [...sources.values()].map((source) => ({ byte, source })),
  );
}
