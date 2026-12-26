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

const SKIPPED_CUSTOM_BLOCKS = new Set(['mermaid', 'spec', 'maka-theme']);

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
  src: string,
  occurrence: number,
): string {
  return `md:${ownerKey}:${segKey}:${occurrence}:${src}`;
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
        // Linked images navigate to the link target rather than opening the image viewer.
        break;
      case 'custom':
        if (inline.name && SKIPPED_CUSTOM_BLOCKS.has(inline.name)) break;
        visitInlines(inline.content, out);
        visitBlocks(inline.children, out);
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
        break;
      case 'custom':
        if (block.name && SKIPPED_CUSTOM_BLOCKS.has(block.name)) break;
        visitBlocks(block.children, out);
        visitInlines(block.content, out);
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

/** Extracts previewable images from a parsed TextView document in reading order. */
export function extractMarkdownImagesFromDocument(
  document: MarkdownDocumentLike | null | undefined,
): ExtractedMarkdownImage[] {
  if (!document) return [];
  const out: ExtractedMarkdownImage[] = [];
  visitBlocks(document.blocks, out);
  if (document.footnotes) {
    for (const footnote of document.footnotes) {
      visitBlocks(footnote.children ?? footnote.blocks, out);
    }
  }
  return out;
}

export type OccurrenceClaimer = {
  claim(src: string): number;
  release(src: string, occurrence: number): void;
};

/**
 * Assigns the lowest unused occurrence index per image `src` within a rendered
 * Markdown segment so mounted views stay aligned with AST extraction order across
 * streaming updates.
 */
export function createOccurrenceClaimer(): OccurrenceClaimer {
  const claimed = new Map<string, Set<number>>();
  return {
    claim(src: string): number {
      let used = claimed.get(src);
      if (!used) {
        used = new Set<number>();
        claimed.set(src, used);
      }
      let next = 0;
      while (used.has(next)) next++;
      used.add(next);
      return next;
    },
    release(src: string, occurrence: number) {
      const used = claimed.get(src);
      if (!used) return;
      used.delete(occurrence);
      if (used.size === 0) claimed.delete(src);
    },
  };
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
      const seen = new Map<string, number>();
      for (const image of segment.images) {
        const occurrence = seen.get(image.src) ?? 0;
        seen.set(image.src, occurrence + 1);
        descriptors.push({
          kind: 'markdown',
          id: markdownImageId(message.ownerKey, segment.segKey, image.src, occurrence),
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

/**
 * Resolves the next target key after a boundary history page loads while the
 * viewer is anchored at `currentKey`.
 */
export type GalleryBoundaryEdge = 'start' | 'end';

export function resolvePendingGalleryStep(
  keys: readonly string[],
  currentKey: string,
  pendingStep: -1 | 1,
): string | null {
  const currentIndex = keys.indexOf(currentKey);
  if (currentIndex < 0) return null;
  return keys[currentIndex + pendingStep] ?? null;
}

export type GalleryStepControllerOptions = {
  keys: () => readonly string[];
  currentKey: () => string;
  select: (key: string) => void;
  canLoadMore?: (edge: GalleryBoundaryEdge) => boolean;
  onBoundary?: (edge: GalleryBoundaryEdge) => boolean | Promise<boolean>;
  onPendingChange?: (step: -1 | 1 | null) => void;
};

export type GalleryStepController = {
  step: (direction: -1 | 1) => void;
  sync: () => void;
  cancel: () => void;
  dispose: () => void;
};

export function createGalleryStepController(
  options: GalleryStepControllerOptions,
): GalleryStepController {
  let active: { step: -1 | 1; token: number; anchorKey: string } | null = null;
  let nextToken = 0;
  let disposed = false;

  const setActive = (next: { step: -1 | 1; token: number; anchorKey: string } | null) => {
    const prevStep = active?.step ?? null;
    active = next;
    const nextStep = next?.step ?? null;
    if (prevStep !== nextStep) options.onPendingChange?.(nextStep);
  };

  const cancel = () => {
    nextToken++;
    setActive(null);
  };

  const dispose = () => {
    disposed = true;
    cancel();
  };

  const sync = () => {
    if (disposed || !active) return;
    const { step, anchorKey } = active;
    const list = options.keys();
    if (!list.includes(anchorKey)) {
      cancel();
      return;
    }
    const nextKey = resolvePendingGalleryStep(list, anchorKey, step);
    if (nextKey !== null) {
      cancel();
      options.select(nextKey);
      return;
    }
    const edge: GalleryBoundaryEdge = step < 0 ? 'start' : 'end';
    if (!options.canLoadMore?.(edge)) {
      cancel();
    }
  };

  const step = (direction: -1 | 1) => {
    if (disposed) return;
    const list = options.keys();
    if (list.length === 0) {
      cancel();
      return;
    }
    const current = options.currentKey();
    const found = list.indexOf(current);
    const index = found >= 0 ? found : 0;
    const immediate = list[index + direction];
    if (immediate !== undefined) {
      cancel();
      options.select(immediate);
      return;
    }
    const edge: GalleryBoundaryEdge = direction < 0 ? 'start' : 'end';
    if (!options.canLoadMore?.(edge) || !options.onBoundary) {
      cancel();
      return;
    }
    const anchorKey = list[index]!;
    if (active && active.step === direction && active.anchorKey === anchorKey) return;
    const token = ++nextToken;
    setActive({ step: direction, token, anchorKey });
    void (async () => {
      while (!disposed && active?.token === token) {
        const beforeList = options.keys();
        if (!beforeList.includes(anchorKey)) {
          cancel();
          return;
        }
        const beforeNext = resolvePendingGalleryStep(beforeList, anchorKey, direction);
        if (beforeNext !== null) {
          cancel();
          options.select(beforeNext);
          return;
        }
        if (!options.canLoadMore?.(edge)) {
          cancel();
          return;
        }
        let advanced = false;
        try {
          advanced = Boolean(await options.onBoundary!(edge));
        } catch {
          advanced = false;
        }
        if (disposed || active?.token !== token) return;
        const afterList = options.keys();
        if (!afterList.includes(anchorKey)) {
          cancel();
          return;
        }
        const afterNext = resolvePendingGalleryStep(afterList, anchorKey, direction);
        if (afterNext !== null) {
          cancel();
          options.select(afterNext);
          return;
        }
        if (!advanced) {
          cancel();
          return;
        }
      }
    })();
  };

  return { step, sync, cancel, dispose };
}
