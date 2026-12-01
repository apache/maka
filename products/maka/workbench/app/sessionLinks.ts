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

export type DocumentTarget = { target: string; label: string; kind: 'Web page' | 'Image' | 'File' };

function inlineLabel(nodes: TextViewInline[]): string {
  return nodes
    .map((node) => {
      if (node.type === 'code') return node.code;
      if (node.type === 'image') return node.alt ?? '';
      if ('text' in node) return node.text ?? '';
      return 'content' in node && node.content ? inlineLabel(node.content) : '';
    })
    .join('');
}

function describeTarget(
  target: string,
  label: string,
  title: string | undefined,
  image: boolean,
): DocumentTarget {
  const web = /^https?:\/\/([^/?#]*)([^?#]*)/i.exec(target);
  const path = web ? web[2] : target.replace(/#L\d+.*$|:\d+(?::\d+)?$/, '');
  const filename = path.split(/[\\/]/).pop() ?? '';
  const kind =
    image || /\.(?:png|jpe?g|gif|svg|webp|avif|bmp|tiff?|ico|heic)$/i.test(filename)
      ? 'Image'
      : web && !/\.(?:pdf|zip|tar|gz|docx?|xlsx?|pptx?|csv|txt|md)$/i.test(filename)
        ? 'Web page'
        : 'File';
  const name = [label.trim(), title?.trim()].find(
    (value) => value && value !== target && !/^https?:\/\//i.test(value),
  );
  const host = web?.[1].split('@').pop();
  return { target, kind, label: name || (kind === 'Web page' ? host : filename) || host || '' };
}

export function documentTargets(document: TextViewDocument): DocumentTarget[] {
  const targets: DocumentTarget[] = [];
  function inlines(nodes: TextViewInline[]) {
    for (const node of nodes) {
      if (node.type === 'link')
        targets.push(describeTarget(node.url, inlineLabel(node.content), node.title, false));
      else if (node.type === 'image')
        targets.push(describeTarget(node.src, node.alt ?? '', node.title, true));
      if ('content' in node && node.content) inlines(node.content);
    }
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
  return targets;
}

export type SessionLink = DocumentTarget & { key: string; sessionId: string; at: number };

export function recentLinks(mentions: SessionLink[]): SessionLink[] {
  const links = new Map<string, SessionLink>();
  for (const mention of mentions.reverse().sort((a, b) => b.at - a.at)) {
    if (!links.has(mention.key)) links.set(mention.key, mention);
  }
  return [...links.values()];
}
