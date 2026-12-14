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

import { TextView, type TextViewBlock } from 'nsh/base';
import { hostQuery, type ServiceMethods } from '../bridge';
import { tr } from '../locale';
import { isPreviewableImage } from './attachments';

export type NotesTarget = { rootId: string; generation: number; noteId?: string };

type Notes = ServiceMethods['notes'];

export function queryNotes<M extends 'search' | 'read' | 'readAsset'>(
  target: NotesTarget,
  method: M,
  input: Notes[M]['input'],
) {
  return hostQuery<Notes[M]['output']>('notes', method, input, target.rootId, target.generation);
}

export function noteTitle(title: string) {
  // The Host may use the first Markdown line (including an image destination) as the title.
  return /^(?:Untitled|---|!\[[^\]]*\]\(.*\)|(?:note-asset|file|data|https?):\/\/\S+)$/i.test(
    title.trim(),
  )
    ? tr('Untitled note')
    : title;
}

function staticBlocks(blocks: TextViewBlock[]) {
  for (const [i, block] of blocks.entries()) {
    if (block.type === 'list') {
      for (const item of block.items) staticBlocks(item.children);
    } else if (block.type === 'blockquote' || block.type === 'details') {
      staticBlocks(block.children);
    } else if (block.type === 'codeBlock' && /^maka-/i.test(block.language ?? '')) {
      blocks[i] = {
        type: 'blockquote',
        children: [
          {
            type: 'paragraph',
            content: [{ type: 'text', text: tr('View this block on your computer.') }],
          },
        ],
      };
    }
  }
}

export function noteDocument(markdown: string) {
  // TextView.parse is synchronous and the Host can return a whole RPC frame of Markdown.
  if (markdown.length > 256 * 1024) return null;
  const document = TextView.parse(markdown, { links: false, frontmatter: true });
  const first = document.blocks[0];
  if (first?.type === 'custom' && first.name === 'frontmatter') document.blocks.shift();
  staticBlocks(document.blocks);
  for (const footnote of document.footnotes ?? []) staticBlocks(footnote.children);
  return document;
}

export async function noteImage(target: NotesTarget, id: string, signal: AbortSignal) {
  const { asset } = await queryNotes(target, 'readAsset', { id });
  const mime = asset?.mimeType === 'image/jpg' ? 'image/jpeg' : asset?.mimeType;
  if (
    signal.aborted ||
    !asset ||
    asset.id !== id ||
    !mime ||
    !isPreviewableImage(mime) ||
    asset.byteLength <= 0 ||
    asset.byteLength > 10 * 1024 * 1024
  )
    throw new Error('Unavailable note image');
  const bytes = Buffer.from(asset.dataBase64, 'base64');
  const hash = crypto.createHash('sha256');
  hash.update(bytes);
  if (bytes.length !== asset.byteLength || hash.digest('hex') !== id.slice(0, 64))
    throw new Error('Invalid note image');
  return new Blob([bytes], { type: mime });
}
