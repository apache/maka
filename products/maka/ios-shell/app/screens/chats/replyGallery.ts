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
import type { ReplyImageSource } from '../../state/attachmentPreview';
import { projectInlines } from './bodyExport.ts';

export type GalleryTile = { url: string; label: string; source: ReplyImageSource };

// Use the parsed nodes: code samples, link titles and hidden Markdown definitions are not images.
export function collectReplyImages(
  document: TextViewDocument,
  resolve: (url: string) => ReplyImageSource | undefined,
) {
  const images = new Map<string, ReplyImageSource>();
  const groups: GalleryTile[][] = [];
  function visit(nodes: TextViewInline[], tiles: GalleryTile[]) {
    for (const node of nodes) {
      if (node.type === 'link' || node.type === 'image') {
        const url = node.type === 'link' ? node.url : node.src;
        const source = resolve(url);
        if (source) {
          images.set(url, source);
          if (node.type === 'link') {
            tiles.push({ url, source, label: projectInlines(node.content, 'txt') || url });
          }
        }
      } else if ('content' in node && node.content) visit(node.content, tiles);
    }
  }
  function blocks(input: TextViewBlock[]): TextViewBlock[] {
    const output: TextViewBlock[] = [];
    for (const block of input) {
      const tiles: GalleryTile[] = [];
      if (block.type === 'paragraph' || block.type === 'heading') visit(block.content, tiles);
      if (block.type === 'list') {
        for (const item of block.items) item.children = blocks(item.children);
      }
      if (block.type === 'blockquote') block.children = blocks(block.children);
      if (block.type === 'table') {
        for (const row of [block.head, ...(block.rows ?? [])])
          for (const cell of row) visit(cell.content, tiles);
      }
      const galleryOnly =
        tiles.length &&
        block.type === 'paragraph' &&
        block.content.every(
          (node) =>
            (node.type === 'link' && images.has(node.url)) ||
            node.type === 'break' ||
            (node.type === 'text' && /^[\s·•|,，、]*$/.test(node.text)),
        );
      if (!galleryOnly) output.push(block);
      if (tiles.length) {
        output.push({
          type: 'custom',
          name: 'reply-gallery',
          attributes: { group: String(groups.length) },
        });
        groups.push(tiles);
      }
    }
    return output;
  }
  document.blocks = blocks(document.blocks);
  return { document, groups, sources: Array.from(images.values()) };
}
