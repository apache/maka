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
import { hasCompleteBody, hasTextPrefix, type Row } from './history';
import type { RowAnnotations } from './MessageAnnotations';
import { annotationSpans } from './messageAnnotationCore';
import { C } from './ui';

/** Canonical history and a live opening address the same original text. */
export function SourceText(props: {
  row(): Row;
  sourceId: string;
  annotations?: RowAnnotations;
  source?: string;
}) {
  const spans = () => {
    const row = props.row();
    const notes = props.annotations?.notes();
    const source = props.source ?? 'plain';
    if (!notes?.length) return annotationSpans(row, undefined, source);
    const complete = hasCompleteBody(row);
    return annotationSpans(
      row,
      complete || hasTextPrefix(row) ? notes : undefined,
      source,
      complete,
    );
  };
  return (
    <Each of={spans()} key={(fragment) => fragment.offset}>
      {(fragment) => (
        <Text
          textSource={{ id: props.sourceId, offset: fragment().offset }}
          style={
            fragment().annotation
              ? {
                  backgroundColor: props.annotations?.active(fragment().annotation!.id)
                    ? C.accent + '40'
                    : C.accent + '20',
                  textDecorationLine: 'underline',
                  textDecorationColor: C.accentText,
                }
              : undefined
          }
          onPress={
            fragment().annotation
              ? () => props.annotations?.edit(fragment().annotation!)
              : undefined
          }
        >
          {fragment().text}
        </Text>
      )}
    </Each>
  );
}
