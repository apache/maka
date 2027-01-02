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

import type { AgentAttachmentImageRead } from '../../../../packages/plugin-sdk/src/index.js';

const IMAGE_MIME_TYPES = new Set([
  'image/png',
  'image/jpeg',
  'image/jpg',
  'image/gif',
  'image/webp',
  'image/avif',
]);

export function isImageAttachment(mime?: string, kind?: string): boolean {
  return (
    IMAGE_MIME_TYPES.has((mime ?? '').toLowerCase()) ||
    (kind === 'image' && (!mime || mime === 'image/*'))
  );
}

export function attachmentImageId(ownerKey: string, attachmentKey: string | number): string {
  return `att:${ownerKey}:${attachmentKey}`;
}

export function markdownImageId(
  ownerKey: string,
  segKey: string,
  imageIndex: number,
  src: string,
): string {
  return `md:${ownerKey}:${segKey}:${imageIndex}:${src}`;
}

export type ExtractedMarkdownImage = {
  readonly src: string;
  readonly alt: string;
  readonly title?: string;
};

type AstInline = {
  readonly type?: string;
  readonly src?: string;
  readonly alt?: string;
  readonly title?: string;
  readonly name?: string;
  readonly content?: readonly AstInline[];
  readonly children?: readonly AstBlock[];
};

type AstTableCell = {
  readonly content?: readonly AstInline[];
};

type AstListItem = {
  readonly children?: readonly AstBlock[];
};

type AstBlock = {
  readonly type?: string;
  readonly name?: string;
  readonly content?: readonly AstInline[];
  readonly summary?: readonly AstInline[];
  readonly children?: readonly AstBlock[];
  readonly items?: readonly AstListItem[];
  readonly head?: readonly AstTableCell[];
  readonly rows?: readonly (readonly AstTableCell[])[];
};

type AstFootnote = {
  readonly children?: readonly AstBlock[];
  readonly blocks?: readonly AstBlock[];
};

export type MarkdownDocumentLike = {
  readonly blocks?: readonly AstBlock[];
  readonly footnotes?: readonly AstFootnote[];
};

function visitInlines(inlines: readonly AstInline[] | undefined, out: ExtractedMarkdownImage[]) {
  if (!inlines) return;
  for (const inline of inlines) {
    if (!inline || typeof inline !== 'object') continue;
    switch (inline.type) {
      case 'image':
        if (typeof inline.src === 'string' && inline.src.length > 0) {
          out.push({
            src: inline.src,
            alt: typeof inline.alt === 'string' ? inline.alt : '',
            ...(typeof inline.title === 'string' ? { title: inline.title } : {}),
          });
        }
        break;
      case 'link':
      case 'custom':
        // Linked images navigate to the link target; custom nodes render via renderCustom, not renderImage.
        break;
      default:
        visitInlines(inline.content, out);
        break;
    }
  }
}

function visitBlocks(blocks: readonly AstBlock[] | undefined, out: ExtractedMarkdownImage[]) {
  if (!blocks) return;
  for (const block of blocks) {
    if (!block || typeof block !== 'object') continue;
    switch (block.type) {
      case 'codeBlock':
      case 'math':
      case 'rule':
      case 'custom':
        break;
      case 'paragraph':
      case 'heading':
        visitInlines(block.content, out);
        break;
      case 'blockquote':
        visitBlocks(block.children, out);
        break;
      case 'details':
        visitInlines(block.summary, out);
        visitBlocks(block.children, out);
        break;
      case 'list':
        if (block.items) {
          for (const item of block.items) visitBlocks(item.children, out);
        }
        break;
      case 'table':
        if (block.head) {
          for (const cell of block.head) visitInlines(cell.content, out);
        }
        if (block.rows) {
          for (const row of block.rows) {
            for (const cell of row) visitInlines(cell.content, out);
          }
        }
        break;
      default:
        visitInlines(block.content, out);
        visitBlocks(block.children, out);
        break;
    }
  }
}

export function extractMarkdownImagesFromDocument(
  document: MarkdownDocumentLike | null | undefined,
): ExtractedMarkdownImage[] {
  if (!document || typeof document !== 'object') return [];
  const out: ExtractedMarkdownImage[] = [];
  visitBlocks(document.blocks, out);
  if (document.footnotes) {
    for (const footnote of document.footnotes) {
      visitBlocks(footnote.children ?? footnote.blocks, out);
    }
  }
  return out;
}

export type BodyMarkdownSegmentImages = {
  readonly segKey: string;
  readonly images: readonly ExtractedMarkdownImage[];
};

export type BodyAttachmentSource = {
  readonly key: string | number;
  readonly name: string;
  readonly mimeType?: string;
  readonly kind?: string;
  readonly read: AgentAttachmentImageRead;
};

export type BodyImageMessageInput = {
  readonly ownerKey: string;
  readonly sessionId: string;
  readonly imageSession?: (target: string) => string;
  readonly attachmentsFirst?: boolean;
  readonly markdownSegments?: readonly BodyMarkdownSegmentImages[];
  readonly attachments?: readonly BodyAttachmentSource[];
};

export type BodyImageDescriptor =
  | {
      readonly kind: 'markdown';
      readonly id: string;
      readonly sessionId: string;
      readonly src: string;
      readonly title: string;
    }
  | {
      readonly kind: 'attachment';
      readonly id: string;
      readonly read: AgentAttachmentImageRead;
      readonly title: string;
    };

export function buildBodyImageDescriptors(
  messages: readonly BodyImageMessageInput[],
): BodyImageDescriptor[] {
  const descriptors: BodyImageDescriptor[] = [];
  const pushMarkdown = (message: BodyImageMessageInput) => {
    if (!message.markdownSegments) return;
    for (const segment of message.markdownSegments) {
      for (let imageIndex = 0; imageIndex < segment.images.length; imageIndex++) {
        const image = segment.images[imageIndex]!;
        descriptors.push({
          kind: 'markdown',
          id: markdownImageId(message.ownerKey, segment.segKey, imageIndex, image.src),
          sessionId: message.imageSession?.(image.src) ?? message.sessionId,
          src: image.src,
          title: image.alt || image.src,
        });
      }
    }
  };
  const pushAttachments = (message: BodyImageMessageInput) => {
    if (!message.attachments) return;
    for (const attachment of message.attachments) {
      if (!isImageAttachment(attachment.mimeType, attachment.kind)) continue;
      descriptors.push({
        kind: 'attachment',
        id: attachmentImageId(message.ownerKey, attachment.key),
        read: attachment.read,
        title: attachment.name,
      });
    }
  };
  for (const message of messages) {
    if (message.attachmentsFirst) {
      pushAttachments(message);
      pushMarkdown(message);
    } else {
      pushMarkdown(message);
      pushAttachments(message);
    }
  }
  return descriptors;
}

export type MarkdownImageSegmentCache<T> = {
  getOrCompute(key: string, options: { streaming: boolean }, compute: () => T): T;
  size(): number;
  has(key: string): boolean;
  clear(): void;
};

/**
 * Bounded LRU cache for finalized Markdown image extraction.
 * Streaming messages bypass the cache completely so growing prefixes never
 * retain large strings or evict finalized entries.
 */
export function createMarkdownImageSegmentCache<T>(limit: number): MarkdownImageSegmentCache<T> {
  const entries = new Map<string, T>();
  return {
    getOrCompute(key, options, compute) {
      if (options.streaming) return compute();
      const cached = entries.get(key);
      if (cached !== undefined) {
        entries.delete(key);
        entries.set(key, cached);
        return cached;
      }
      const computedValue = compute();
      if (entries.size >= limit) {
        const oldest = entries.keys().next().value;
        if (oldest !== undefined) entries.delete(oldest);
      }
      entries.set(key, computedValue);
      return computedValue;
    },
    size: () => entries.size,
    has: (key) => entries.has(key),
    clear: () => entries.clear(),
  };
}

export type BoundedLoadedMap<V> = {
  get(id: string): V | undefined;
  set(id: string, value: V, owner?: object): boolean;
  delete(id: string, owner?: object): boolean;
  size(): number;
  clear(): void;
};

/**
 * Bounded LRU store for loaded gallery image metadata, guarded by an optional
 * mount-owner token so an unmounting stale instance cannot evict a newer owner.
 */
export function createBoundedLoadedMap<V>(
  limit: number,
  equals: (a: V, b: V) => boolean,
): BoundedLoadedMap<V> {
  const entries = new Map<string, { value: V; owner?: object }>();
  return {
    get(id) {
      const hit = entries.get(id);
      if (!hit) return undefined;
      entries.delete(id);
      entries.set(id, hit);
      return hit.value;
    },
    set(id, value, owner) {
      const prev = entries.get(id);
      if (prev && equals(prev.value, value)) {
        if (owner !== undefined) prev.owner = owner;
        entries.delete(id);
        entries.set(id, prev);
        return false;
      }
      entries.delete(id);
      entries.set(id, { value, owner });
      while (entries.size > limit) {
        const oldest = entries.keys().next().value;
        if (oldest === undefined) break;
        entries.delete(oldest);
      }
      return true;
    },
    delete(id, owner) {
      const prev = entries.get(id);
      if (!prev) return false;
      if (owner !== undefined && prev.owner !== undefined && prev.owner !== owner) return false;
      return entries.delete(id);
    },
    size: () => entries.size,
    clear: () => entries.clear(),
  };
}
