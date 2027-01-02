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

import { Text } from 'nsh';
import {
  searchMatchBackground,
  splitSourceFragments,
  type SegmentSearchHighlight,
} from './conversationFindCore';
import type { Row } from './history';
import { useResolvedTheme } from '@maka-agent/ui';

/** Canonical history and a live opening address the same original text. */
export function SourceText(props: {
  row(): Row;
  sourceId: string;
  highlight?(): SegmentSearchHighlight | null;
}) {
  const theme = () => useResolvedTheme();
  const fragments = () => props.row().fragments ?? [{ offset: 0, text: props.row().text }];
  const slices = () => {
    const active = props.highlight?.();
    if (!active || active.ranges.length === 0) return null;
    return splitSourceFragments(fragments(), active.ranges, active.current);
  };
  return (
    <If
      when={slices() !== null}
      else={
        <Each of={fragments()} key={(fragment) => fragment.offset}>
          {(fragment) => (
            <Text textSource={{ id: props.sourceId, offset: fragment().offset }}>
              {fragment().text}
            </Text>
          )}
        </Each>
      }
    >
      <Each of={slices() ?? []} key={(slice) => `${slice.offset}:${slice.text.length}`}>
        {(slice) => (
          <Text
            textSource={{ id: props.sourceId, offset: slice().offset }}
            style={
              slice().kind === 'plain'
                ? undefined
                : {
                    backgroundColor: searchMatchBackground(
                      theme().dark,
                      slice().kind === 'current',
                    ),
                  }
            }
          >
            {slice().text}
          </Text>
        )}
      </Each>
    </If>
  );
}
