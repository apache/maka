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

import {
  batch,
  cleanup,
  computed,
  effect,
  host,
  LayoutAnimation,
  lifecycle,
  Picker,
  reduceMotion,
  signal,
  untracked,
  type Accessor,
} from 'nsh';
import { iosAttachments, type MediaPick } from 'maka/host';
import type {
  AgentAttachment,
  AgentAttachmentUploadResult,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { tr } from '../locale';
import { motion } from '../theme/tokens';
import { showToast } from './hostPool';

export const attachmentLimit = 4;
const maxBytes = 16 * 1024 * 1024;
// Raster formats shared by the iOS decoder and agent.attachmentImage.
const previewImageMimeTypes = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
  'image/avif',
]);

export const isPreviewableImage = (mimeType: string) => previewImageMimeTypes.has(mimeType);

export const isVideo = (mimeType: string) => mimeType.startsWith('video/');

export type AttachmentInfo = Pick<AgentAttachment, 'name' | 'mimeType' | 'bytes'>;
export type ReadyAttachment = AttachmentInfo & { id: string };
export type PickerKind = 'photos' | 'camera' | 'files';
type Local = { url: string; picker: PickerKind | 'drop' };
type Entry = {
  key: number;
  info: AttachmentInfo;
  local?: Local;
  video?: { duration: number; thumbnail: string };
};
type LocalEntry = Entry & { local: Local };
export type DropReview = {
  entries: readonly LocalEntry[];
  confirm: () => void;
  cancel: () => void;
};
type DroppedFile = { file: File | null; name: string; status: 'read' | 'tooLarge' };

export type DraftAttachment = Entry &
  (
    | { kind: 'preparing' | 'encodeFailed'; media: MediaPick; picker: PickerKind }
    | { kind: 'captureFailed'; media: MediaPick; picker: 'camera'; tooLarge: boolean }
    | { kind: 'uploading'; attempt: string; phase: 'waiting' | 'uploading' | 'confirming' }
    | { kind: 'ready'; info: ReadyAttachment }
    | {
        kind: 'failed';
        reason:
          | 'too_large'
          | 'not_submitted'
          | 'unconfirmed'
          | 'invalid_file'
          | 'closed'
          | 'archived';
        action: 'retry' | 'pick' | 'remove';
        picker: PickerKind;
      }
  );

export type UploadResult =
  | AgentAttachmentUploadResult
  | { kind: 'cancelled' | 'not_submitted' | 'unconfirmed' | 'too_large' };

export function conversationKey(rootId: string, sessionId: string): string {
  return rootId + '::' + sessionId;
}

const empty: readonly DraftAttachment[] = [];
const drafts = signal<ReadonlyMap<string, readonly DraftAttachment[]>>(new Map());
let nextKey = 0;
const owners = new Map<string, string>();

export const draftAttachments = (key: string) => drafts().get(key) ?? empty;

function update(
  key: string,
  change: (items: readonly DraftAttachment[]) => readonly DraftAttachment[],
) {
  drafts.update((current) => {
    const items = current.get(key) ?? empty;
    const next = change(items);
    if (next === items) return current;
    const following = new Map(current);
    if (next.length) following.set(key, next);
    else following.delete(key);
    return following;
  });
}

function animateAttachmentChange() {
  if (reduceMotion()) return;
  const fade = { type: 'easeInEaseOut', property: 'opacity' } as const;
  LayoutAnimation.configureNext({ duration: motion.fast, create: fade, delete: fade });
}

function release(item: DraftAttachment) {
  if ('media' in item) item.media.dispose();
  if (item.local) URL.revokeObjectURL(item.local.url);
  if (item.kind === 'uploading') iosAttachments.cancel(item.attempt);
}

function remove(owner: string, key: number) {
  animateAttachmentChange();
  update(owner, (items) =>
    items.filter((item) => {
      if (item.key !== key) return true;
      release(item);
      return false;
    }),
  );
}

export function takeAttachmentSnapshot(owner: string): readonly ReadyAttachment[] | null {
  const items = draftAttachments(owner);
  return items.every((item) => item.kind === 'ready') ? items.map((item) => item.info) : null;
}

export function consumeAttachments(owner: string, snapshot: readonly ReadyAttachment[]) {
  if (!snapshot.length) return;
  update(owner, (items) =>
    items.filter((item) => {
      if (item.kind !== 'ready' || !snapshot.includes(item.info)) return true;
      release(item);
      return false;
    }),
  );
}

export function mergeAttachments(owner: string, snapshot: readonly ReadyAttachment[]) {
  const items = draftAttachments(owner);
  const additional = snapshot.filter(
    ({ id }) => !items.some((item) => item.kind === 'ready' && item.info.id === id),
  );
  if (items.length + additional.length > attachmentLimit) {
    showToast(tr('Attachment limit reached ({count})', { count: attachmentLimit }));
    return false;
  }
  if (additional.length) {
    update(owner, (items) => [
      ...items,
      ...additional.map((info) => ({ kind: 'ready' as const, key: ++nextKey, info })),
    ]);
  }
  return true;
}

function patchAttempt(
  attempt: string,
  change: (item: Extract<DraftAttachment, { kind: 'uploading' }>) => DraftAttachment | null,
) {
  const owner = owners.get(attempt);
  if (!owner) return;
  update(owner, (items) => {
    const index = items.findIndex((item) => item.kind === 'uploading' && item.attempt === attempt);
    const item = items[index];
    if (item?.kind !== 'uploading') return items;
    const next = change(item);
    const list = items.slice();
    if (next) list[index] = next;
    else list.splice(index, 1);
    return list;
  });
}

host.on('ios.attachmentProgress', (data) => {
  const { attemptId, phase } = data as { attemptId: string; phase: 'uploading' | 'confirming' };
  patchAttempt(attemptId, (item) => ({ ...item, phase }));
});

async function upload(
  owner: string,
  rootId: string,
  sessionId: string,
  generation: number,
  item: Extract<DraftAttachment, { kind: 'uploading' }> & { local: Local },
) {
  const { attempt, local } = item;
  owners.set(attempt, owner);
  let result: UploadResult;
  try {
    result = await iosAttachments.upload(
      rootId,
      generation,
      sessionId,
      attempt,
      item.info.name,
      local.url,
    );
  } catch (cause) {
    console.warn('Could not start attachment upload', cause);
    result = { kind: 'unconfirmed' };
  }
  patchAttempt(attempt, (current) => {
    const { key, info, local: preview } = current;
    if (result.kind === 'uploaded') {
      const { sessionId: target, ...record } = result.attachment;
      if (target === sessionId) {
        const keep =
          isPreviewableImage(record.mimeType) || isVideo(record.mimeType) ? preview : undefined;
        if (!keep && preview) URL.revokeObjectURL(preview.url);
        return { key, info: record, local: keep, video: current.video, kind: 'ready' };
      }
      console.warn('Host returned an attachment for a different session', target);
      result = { kind: 'unconfirmed' };
    }
    if (result.kind === 'too_large') {
      if (preview?.picker === 'camera') {
        return {
          key,
          info,
          local: preview,
          video: current.video,
          kind: 'failed',
          reason: 'too_large',
          action: 'remove',
          picker: 'camera',
        };
      }
      if (preview) URL.revokeObjectURL(preview.url);
      showToast(tr('{name} exceeds 16 MiB', { name: info.name }));
      return null;
    }
    const reason =
      result.kind === 'rejected'
        ? result.reason
        : result.kind === 'cancelled'
          ? 'not_submitted'
          : result.kind;
    const action =
      reason === 'not_submitted'
        ? preview
          ? 'retry'
          : 'pick'
        : reason === 'invalid_file'
          ? 'pick'
          : 'remove';
    const keep = action === 'retry' || local.picker === 'camera';
    if (!keep && preview) URL.revokeObjectURL(preview.url);
    return {
      key,
      info,
      kind: 'failed',
      reason,
      action: action === 'pick' && local.picker === 'camera' ? 'remove' : action,
      video: current.video,
      picker: local.picker === 'drop' ? 'files' : local.picker,
      local: keep ? preview : undefined,
    };
  });
  owners.delete(attempt);
}

export function createAttachmentComposer(
  rootId: string,
  sessionId: string,
  active: Accessor<boolean>,
  generation: Accessor<number | undefined>,
) {
  const owner = conversationKey(rootId, sessionId);
  const picking = signal(false);
  let lease: object | undefined;
  function detach(dropsOnly: boolean) {
    untracked(() =>
      update(owner, (items) =>
        items.map((item) => {
          if (dropsOnly && item.local?.picker !== 'drop') return item;
          if ('media' in item) {
            // A camera capture has no other copy in Photos. Its owner is the
            // conversation draft, not this screen's connection lease.
            if (item.picker === 'camera') return item;
            item.media.dispose();
            return {
              key: item.key,
              info: item.info,
              kind: 'failed',
              reason: 'not_submitted',
              action: 'pick',
              picker: item.picker,
            };
          }
          if (item.kind === 'uploading') iosAttachments.cancelBeforeConfirm(item.attempt);
          if (item.kind !== 'ready' && item.local?.picker === 'camera') return item;
          if (item.local) URL.revokeObjectURL(item.local.url);
          if (item.kind === 'failed' && item.action === 'retry') {
            return { ...item, action: 'pick', local: undefined };
          }
          return item.local ? { ...item, local: undefined } : item;
        }),
      ),
    );
  }
  effect(() => {
    if (!active() || generation() === undefined) return;
    lease = {};
    cleanup(() => {
      lease = undefined;
      detach(false);
    });
  });
  effect(() => {
    if (active() && lifecycle() === 'background') detach(true);
  });
  const items = () => draftAttachments(owner);
  const begin = (entry: LocalEntry, bound: number, replace?: number) => {
    const item = {
      ...entry,
      kind: 'uploading' as const,
      attempt: crypto.randomUUID(),
      phase: 'waiting' as const,
    };
    update(owner, (items) => {
      if (replace === undefined) return [...items, item];
      return items.map((previous) => (previous.key === replace ? item : previous));
    });
    void upload(owner, rootId, sessionId, bound, item);
  };
  function dropTarget(editable: Accessor<boolean>) {
    const offered = signal(0);
    const review = signal<DropReview | null>(null);
    // A late camera capture stays in its draft even if another edit filled it.
    const slots = () => Math.max(0, attachmentLimit - items().length);
    const bound = computed(() =>
      active() && lifecycle() === 'active' && !picking() && editable() ? generation() : undefined,
    );
    const listening = () => bound() !== undefined && !review();
    const hovering = () => offered() > 0 && offered() <= slots();
    const leave = () => offered.set(0);
    const limitNotice = () =>
      showToast(tr('Remaining attachment slots: {count}', { count: slots() }));
    effect(() => {
      bound();
      return () => {
        leave();
        untracked(review)?.cancel();
      };
    });

    effect(() => {
      if (offered() && listening() && offered() > slots()) limitNotice();
    });
    const enter = ({ mimeTypes }: { mimeTypes: string[] }) => {
      if (!listening()) return;
      offered.set(mimeTypes.length);
    };
    const receive = ({ files }: { files: DroppedFile[] }) => {
      leave();
      const connection = bound();
      const dropLease = lease;
      if (connection === undefined || review() || !dropLease) return;
      if (!files.length) return showToast(tr('Could not read the dropped files.'));
      if (files.length > slots()) return limitNotice();
      const accepted: File[] = [];
      for (const { file, name, status } of files) {
        if (status === 'tooLarge' || !file || file.size > maxBytes) {
          showToast(tr('{name} exceeds 16 MiB', { name }));
          return;
        }
        accepted.push(file);
      }
      const entries: LocalEntry[] = [];
      const release = () => {
        for (const entry of entries) URL.revokeObjectURL(entry.local.url);
      };
      try {
        for (const file of accepted) {
          entries.push({
            key: ++nextKey,
            info: { name: file.name, mimeType: file.type, bytes: file.size },
            local: { picker: 'drop', url: URL.createObjectURL(file) },
          });
        }
      } catch (cause) {
        release();
        console.warn('Could not stage dropped attachments', cause);
        return showToast(tr('Could not read the dropped files.'));
      }

      // Until confirm takes this exact batch, no draft or Host call owns its URLs.
      const previewMs = 60_000;
      const deadline = Date.now() + previewMs;
      const take = () => {
        if (review() !== pending) return false;
        clearTimeout(timer);
        review.set(null);
        return true;
      };
      const pending: DropReview = {
        entries,
        cancel: () => {
          if (take()) release();
        },
        confirm: () =>
          batch(() => {
            if (!take()) return;
            if (bound() !== connection || lease !== dropLease) return release();
            if (Date.now() >= deadline) {
              release();
              return showToast(tr('Attachment preview expired.'));
            }
            if (entries.length > slots()) {
              release();
              return limitNotice();
            }
            animateAttachmentChange();
            for (const entry of entries) begin(entry, connection);
          }),
      };
      const timer = setTimeout(() => {
        if (review() !== pending) return;
        pending.cancel();
        showToast(tr('Attachment preview expired.'));
      }, previewMs);
      review.set(pending);
    };
    return { listening, slots, hovering, enter, leave, receive, review };
  }

  const prepare = async (
    entry: Extract<DraftAttachment, { kind: 'preparing' | 'encodeFailed' }>,
    bound: number,
    started: object,
  ) => {
    const { key, media, picker } = entry;
    const current = () =>
      items().some((item) => item.key === key && 'media' in item && item.media === media);
    const replace = (next: DraftAttachment) =>
      update(owner, (items) => items.map((item) => (item.key === key ? next : item)));
    let video = entry.video;
    let info = entry.info;
    try {
      if (!video) {
        const metadata = await media.load();
        if (!current()) return;
        if ('thumbnail' in metadata) video = metadata;
        else info = { ...info, name: metadata.name };
        replace({ ...entry, info, video });
      }
      const file = await media.encode();
      if (!current()) return;
      const prepared = {
        key,
        video,
        info: { name: info.name, mimeType: file.type, bytes: file.size },
        local: { picker, url: URL.createObjectURL(file) },
      };
      if (lease !== started) {
        replace({ ...prepared, kind: 'failed', reason: 'not_submitted', action: 'retry', picker });
      } else {
        begin(prepared, bound, key);
      }
      media.dispose();
    } catch (cause) {
      if (!current()) return;
      const tooLarge = (cause as { code?: string }).code === 'too_large';
      if (picker === 'camera' && media.video && (tooLarge || !video)) {
        replace({ key, info, video, media, picker, kind: 'captureFailed', tooLarge });
      } else if (tooLarge) {
        remove(owner, key);
        showToast(tr('{name} exceeds 16 MiB', { name: info.name }));
      } else if (video) {
        replace({ ...entry, video, kind: 'encodeFailed' });
      } else {
        media.dispose();
        replace({ key, info, kind: 'failed', reason: 'invalid_file', action: 'pick', picker });
      }
    }
  };
  const pick = async (picker: PickerKind, replace?: number) => {
    const bound = generation();
    const pickingLease = lease;
    if (bound === undefined || !active() || !pickingLease || picking()) return;
    const slots = () =>
      attachmentLimit -
      items().length +
      Number(replace !== undefined && items().some(({ key }) => key === replace));
    const limit = replace === undefined ? slots() : Math.min(1, slots());
    if (limit <= 0) return;
    picking.set(true);
    try {
      const valid = () =>
        active() &&
        lease === pickingLease &&
        generation() === bound &&
        (replace === undefined || items().some(({ key }) => key === replace));
      if (picker !== 'files') {
        const selected = await iosAttachments.pickMedia(picker === 'camera', limit);
        if (selected.length && valid()) animateAttachmentChange();
        for (const media of selected) {
          if (picker !== 'camera' && (!valid() || slots() <= 0)) {
            media.dispose();
            continue;
          }
          const target =
            replace !== undefined && items().some(({ key }) => key === replace)
              ? replace
              : undefined;
          const item = {
            kind: 'preparing' as const,
            media,
            picker,
            key: target ?? ++nextKey,
            info: {
              name: media.name,
              mimeType: media.video ? 'video/mp4' : 'image/jpeg',
              bytes: 0,
            },
          };
          update(owner, (items) =>
            target === undefined
              ? [...items, item]
              : items.map((previous) => (previous.key === target ? item : previous)),
          );
          void prepare(item, bound, pickingLease);
        }
        return;
      }
      const selected = await Picker.pickFiles({ multiple: limit > 1, limit, maxSize: maxBytes });
      if (!valid()) return;
      const rejected: string[] = [];
      let remaining = replace === undefined ? slots() : 1;
      let animating = false;
      for (const picked of selected) {
        const file = picked.file;
        const name = file?.name ?? ('name' in picked ? picked.name : '');
        if (!file || file.size > maxBytes) {
          rejected.push(tr('{name} exceeds 16 MiB', { name }));
          continue;
        }
        if (remaining <= 0) continue;
        remaining--;
        if (!animating) {
          animateAttachmentChange();
          animating = true;
        }
        begin(
          {
            key: replace ?? ++nextKey,
            info: { name, mimeType: file.type, bytes: file.size },
            local: { picker, url: URL.createObjectURL(file) },
          },
          bound,
          replace,
        );
      }
      if (rejected.length) showToast(rejected.join('\n'));
    } catch (cause) {
      console.warn('Could not select attachments', cause);
      if (lease !== pickingLease) return;
      const code = (cause as { code?: string }).code;
      showToast(
        code === 'camera_unavailable'
          ? tr('Camera unavailable on this device')
          : code === 'camera_denied'
            ? tr('Camera access required')
            : tr('Could not select attachments.'),
      );
    } finally {
      picking.set(false);
    }
  };
  return {
    items,
    dropTarget,
    canPick: () => generation() !== undefined && !picking() && items().length < attachmentLimit,
    pick,
    remove: (key: number) => remove(owner, key),
    recover: (key: number) => {
      const item = items().find((item) => item.key === key);
      if (item?.kind === 'encodeFailed') {
        const bound = generation();
        if (bound !== undefined && active() && lease) {
          const pending = { ...item, kind: 'preparing' as const };
          update(owner, (items) => items.map((it) => (it.key === key ? pending : it)));
          void prepare(pending, bound, lease);
        }
        return;
      }
      if (item?.kind !== 'failed') return;
      if (item.action === 'pick') void pick(item.picker, key);
      if (item.action === 'retry') {
        const bound = generation();
        if (bound !== undefined && active() && item.local) {
          begin({ key, info: item.info, local: item.local, video: item.video }, bound, key);
        }
      }
    },
  };
}

export type AttachmentComposer = ReturnType<typeof createAttachmentComposer>;
