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
import { replyImageKey, replyImageName, type ReplyImageSource } from '../../state/replyImages.ts';
import { projectInlines } from './bodyExport.ts';

export type GalleryTile = { label: string; source: ReplyImageSource };

export type ReplyGalleryResult = {
  document: TextViewDocument;
  groups: GalleryTile[][];
  sources: ReplyImageSource[];
};

export function replyMarkdownInput(
  body: string,
  parsed: Pick<ReplyGalleryResult, 'document'> | undefined,
): { markdown: string | undefined; document: TextViewDocument | undefined } {
  if (parsed) return { markdown: undefined, document: parsed.document };
  return { markdown: body, document: undefined };
}

// NSH labels the outer link/image button from the display document, not renderImage.
export function normalizeReplyImageAlts(
  document: TextViewDocument,
  resolve: (url: string) => ReplyImageSource | undefined,
  original: string,
) {
  function visit(nodes: (TextViewBlock | TextViewInline)[]) {
    for (const node of nodes) {
      if (node.type === 'image' && node.alt?.trim().startsWith('tool-result-image-')) {
        const source = resolve(node.src);
        if (source) node.alt = replyImageName(source, node.alt, original);
      }
      if ('content' in node && node.content) visit(node.content);
      if ('children' in node && node.children) visit(node.children);
      if (node.type === 'details' && node.summary) visit(node.summary);
      if (node.type === 'list') for (const item of node.items) visit(item.children);
      if (node.type === 'table')
        for (const row of [node.head, ...(node.rows ?? [])])
          for (const cell of row) visit(cell.content);
    }
  }
  visit(document.blocks);
  for (const note of document.footnotes ?? []) visit(note.children);
}

// NSH also uses block flow for image-only table cells. Measure the parent,
// not the source pixels or the conversation width.
export function fitReplyImage(
  image: { width: number; height: number },
  width: number,
  height: number,
) {
  if (!(image.width > 0 && image.height > 0 && width > 0 && height > 0)) return undefined;
  const scale = Math.min(1, width / image.width, height / image.height);
  return { width: image.width * scale, height: image.height * scale };
}

// Use the parsed nodes: code samples, link titles and hidden Markdown definitions are not images.
export function collectReplyImages(
  document: TextViewDocument,
  resolve: (url: string) => ReplyImageSource | undefined,
  groupPhotos = false,
) {
  const images = new Map<string, ReplyImageSource>();
  const groups: GalleryTile[][] = [];
  function containsImage(nodes: TextViewInline[]): boolean {
    return nodes.some(
      (node) =>
        node.type === 'image' ||
        ('content' in node && !!node.content && containsImage(node.content)),
    );
  }
  function visit(nodes: TextViewInline[], tiles: Map<string, GalleryTile>) {
    let linksOnly = true;
    for (const node of nodes) {
      if (node.type === 'break' || (node.type === 'text' && /^[\s·•|,，、]*$/.test(node.text)))
        continue;
      if (node.type === 'link' || node.type === 'image') {
        const url = node.type === 'link' ? node.url : node.src;
        const source = resolve(url);
        if (source) {
          const key = replyImageKey(source);
          images.set(key, source);
          if (node.type === 'link') {
            // Keep linked images in TextView so the enclosing link still owns the tap.
            if (groupPhotos && containsImage(node.content)) {
              linksOnly = false;
              continue;
            }
            if (!tiles.has(key))
              tiles.set(key, { source, label: projectInlines(node.content, 'txt') || url });
            continue;
          }
        }
      } else if ('content' in node && node.content) visit(node.content, tiles);
      linksOnly = false;
    }
    return linksOnly;
  }
  function blocks(input: TextViewBlock[]): TextViewBlock[] {
    const output: TextViewBlock[] = [];
    function gallery(tiles: GalleryTile[], name: 'reply-photos' | 'reply-gallery') {
      output.push({
        type: 'custom',
        name,
        attributes: { group: String(groups.length) },
      });
      groups.push(tiles);
    }
    let photos = new Map<string, GalleryTile>();
    let photoCount = 0;
    let single: TextViewBlock | undefined;
    function flush() {
      if (photoCount > 1) gallery(Array.from(photos.values()), 'reply-photos');
      else if (single) output.push(single);
      photos = new Map();
      photoCount = 0;
      single = undefined;
    }
    for (const block of input) {
      if (groupPhotos && block.type === 'paragraph') {
        const batch: GalleryTile[] = [];
        const onlyPhotos = block.content.every((node) => {
          if (node.type === 'break' || (node.type === 'text' && !node.text.trim())) return true;
          if (node.type !== 'image') return false;
          const source = resolve(node.src);
          if (!source) return false;
          batch.push({ source, label: node.alt?.trim() || '' });
          return true;
        });
        if (onlyPhotos && batch.length) {
          for (const tile of batch) {
            const key = replyImageKey(tile.source);
            images.set(key, tile.source);
            if (!photos.has(key)) photos.set(key, tile);
            photoCount++;
          }
          single = block;
          continue;
        }
      }
      if (photoCount) flush();
      const tiles = new Map<string, GalleryTile>();
      const linksOnly =
        (block.type === 'paragraph' || block.type === 'heading') && visit(block.content, tiles);
      if (block.type === 'list') {
        for (const item of block.items) item.children = blocks(item.children);
      }
      if (block.type === 'blockquote') block.children = blocks(block.children);
      if (block.type === 'table') {
        for (const row of [block.head, ...(block.rows ?? [])])
          for (const cell of row) visit(cell.content, tiles);
      }
      if (block.type !== 'paragraph' || !linksOnly || !tiles.size) output.push(block);
      if (tiles.size) gallery(Array.from(tiles.values()), 'reply-gallery');
    }
    if (photoCount) flush();
    return output;
  }
  document.blocks = blocks(document.blocks);
  return { document, groups, sources: Array.from(images.values()) };
}
