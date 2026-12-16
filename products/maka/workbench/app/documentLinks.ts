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

import type { TextViewBlock, TextViewDocument, TextViewInline } from 'nsh/base';

export function visitDocumentLinks(
  document: TextViewDocument,
  visit: (
    node: Extract<TextViewInline, { type: 'link' | 'image' }>,
    nodes: TextViewInline[],
    index: number,
  ) => void,
) {
  function inlines(nodes: TextViewInline[]) {
    nodes.forEach((node, index) => {
      if (node.type === 'link' || node.type === 'image') visit(node, nodes, index);
      if ('content' in node && node.content) inlines(node.content);
    });
  }
  function blocks(nodes: TextViewBlock[]) {
    for (const node of nodes) {
      if (node.type === 'codeBlock') continue;
      if ('content' in node && node.content) inlines(node.content);
      if (node.type === 'details') inlines(node.summary);
      if ('children' in node && node.children) blocks(node.children);
      if (node.type === 'list') for (const item of node.items) blocks(item.children);
      if (node.type === 'table') {
        for (const cell of node.head) inlines(cell.content);
        for (const row of node.rows ?? []) for (const cell of row) inlines(cell.content);
      }
    }
  }
  blocks(document.blocks);
  for (const note of document.footnotes ?? []) blocks(note.children);
}
