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

import type { AgentAttachmentIsImageRead } from '../../../../packages/plugin-sdk/src/generated/runtime.ts';
import { computed, effect, signal } from 'nsh';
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
  const path = web ? web[2] : target.split(/[?#]/, 1)[0].replace(/:\d+(?::\d+)?$/, '');
  const filename =
    path
      .replace(/^attachment:/, '')
      .replace(/[\\/]+$/, '')
      .split(/[\\/]/)
      .pop() ?? '';
  const kind =
    image || /\.(?:png|jpe?g|gif|svg|webp|avif|bmp|tiff?|ico|heic)$/i.test(filename)
      ? 'Image'
      : web && !/\.(?:pdf|zip|tar|gz|docx?|xlsx?|pptx?|csv)$/i.test(filename)
        ? 'Web page'
        : 'File';
  const name = [label.trim(), title?.trim()].find(
    (value) => value && value !== target && !/^https?:\/\//i.test(value),
  );
  const host = web?.[1].split('@').pop();
  return { target, kind, label: name || (kind === 'Web page' ? host : filename) || host || target };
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

export function accessibleLinkNames(links: readonly SessionLink[]): Map<string, string> {
  const names = new Map<string, string>();
  const counts = new Map<string, number>();
  for (const { label } of links) counts.set(label, (counts.get(label) ?? 0) + 1);
  const spokenCounts = new Map<string, number>();
  for (const { key, label, target } of links) {
    let name = label;
    if (counts.get(label)! > 1) {
      const web = /^https?:\/\/([^/?#]+)([^?#]*)/i.exec(target);
      const host = web?.[1].split('@').pop();
      const path = (web ? web[2] : target.split(/[?#]/, 1)[0]).replace(/[\\/]+$/, '');
      const parts = path.split(/[\\/]/).filter(Boolean);
      if (parts.at(-1) === label) parts.pop();
      const context = [host !== label && host, ...parts].filter(Boolean).join('/');
      if (context) name += ' · ' + context;
    }
    names.set(key, name);
    spokenCounts.set(name, (spokenCounts.get(name) ?? 0) + 1);
  }
  const ordinals = new Map<string, number>();
  for (const [key, name] of names) {
    if (spokenCounts.get(name)! < 2) continue;
    const ordinal = (ordinals.get(name) ?? 0) + 1;
    ordinals.set(name, ordinal);
    names.set(key, name + ' · ' + ordinal);
  }
  return names;
}

type LinkList = () => readonly SessionLink[];
type ReadAttachment = (ref: AgentAttachmentIsImageRead) => Promise<boolean>;

function createAttachmentLookup(read: ReadAttachment) {
  const results = new Map<string, Promise<boolean>>();
  const queued = new Map<string, { run(): void; cancel(): void }>();
  let active = 0;
  const drain = () => {
    for (const [key, job] of queued) {
      if (active >= 4) break;
      queued.delete(key);
      active++;
      job.run();
    }
  };
  return (links: readonly SessionLink[]) => {
    const current = new Set<string>();
    const probes = new Map<string, Promise<boolean>>();
    for (const link of links) {
      const match = /^(?:attachment:|maka:\/\/runtime\/attachments\/)([A-Za-z0-9_-]+)$/.exec(
        link.target,
      );
      if (!match) continue;
      const ref = { sessionId: link.sessionId, id: match[1] };
      const key = JSON.stringify(ref);
      current.add(key);
      if (link.kind !== 'File') continue;
      let result = results.get(key);
      if (!result) {
        const pending = new Promise<boolean>((resolve) => {
          queued.set(key, {
            cancel: () => resolve(false),
            async run() {
              try {
                resolve(await read(ref));
              } catch (reason) {
                if (results.get(key) === pending) results.delete(key);
                console.warn('Could not identify session link attachment', reason);
                resolve(false);
              } finally {
                active--;
                drain();
              }
            },
          });
        });
        result = pending;
        results.set(key, result);
      }
      probes.set(link.key, result);
    }
    for (const key of results.keys()) {
      if (current.has(key)) continue;
      results.delete(key);
      queued.get(key)?.cancel();
      queued.delete(key);
    }
    drain();
    return probes;
  };
}

// The conversation owns the links accessor across inspector mounts.
const attachmentLookups = new WeakMap<LinkList, ReturnType<typeof createAttachmentLookup>>();

export function inspectorAttachmentKinds(links: LinkList, read: ReadAttachment) {
  let lookup = attachmentLookups.get(links);
  if (!lookup) {
    lookup = createAttachmentLookup(read);
    attachmentLookups.set(links, lookup);
  }
  const probes = signal(new Map<string, Promise<boolean>>());
  effect(() => {
    probes.set(lookup(links()));
  });
  return (link: () => SessionLink) => {
    const verified = signal(false);
    const probe = computed(() => probes().get(link().key));
    effect(() => {
      const pending = probe();
      verified.set(false);
      if (!pending) return;
      let current = true;
      void pending.then((image) => {
        if (current) verified.set(image);
      });
      return () => {
        current = false;
      };
    });
    return () => (verified() ? 'Image' : link().kind);
  };
}
