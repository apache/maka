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
  reduceMotion,
  signal,
  untracked,
  type Accessor,
  type PasteEvent,
} from 'nsh';
import { iosAttachments, type MediaPick, type UploadFile } from 'maka/host';
import type {
  AgentAttachment,
  AgentAttachmentUploadResult,
} from '../../../../../packages/plugin-sdk/src/generated/runtime';
import { tr } from '../locale';
import { motion } from '../theme/tokens';
import { showToast } from './hostPool';

// NSH MAX_PICKED applies to a single provider batch, never to a draft.
const pickerBatch = 100;
const residentBytes = 64 * 1024 * 1024;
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
export type PickerKind = 'photos' | 'camera' | 'files' | 'scan';
type Local = { picker?: PickerKind | 'drop' } & (
  | { url: string; staged?: never }
  | { staged: UploadFile; url?: never }
);

function localFile(file: Blob | UploadFile, picker: PickerKind): Local {
  return 'mime' in file ? { picker, staged: file } : { picker, url: URL.createObjectURL(file) };
}

function releaseLocal(local: Local) {
  if (local.staged) local.staged.dispose();
  else URL.revokeObjectURL(local.url);
}

type DraftImage = {
  rootId: string;
  sessionId: string;
  generation: number;
  artifactId?: string;
  name: string;
  blob: Blob;
};
type Entry = {
  key: number;
  info: AttachmentInfo;
  local?: Local;
  replyImageId?: string;
  video?: { duration: number; thumbnail: string | null };
};
type LocalEntry = Entry & { local: Local };
type DroppedEntry = LocalEntry & { local: { url: string } };
export type DropReview = {
  entries: readonly DroppedEntry[];
  confirm: () => void;
  cancel: () => void;
};
type DroppedFile = { size?: number; file: File | null; name: string; status: 'read' | 'tooLarge' };

export type DraftAttachment = Entry &
  (
    | { kind: 'preparing' | 'encodeFailed'; media: MediaPick; picker: PickerKind }
    | { kind: 'captureFailed'; media: MediaPick; picker: 'camera'; tooLarge: boolean }
    | { kind: 'uploading'; attempt: string; phase: 'waiting' | 'uploading' | 'confirming' }
    | { kind: 'ready'; info: ReadyAttachment }
    | ({
        kind: 'failed';
        reason:
          | 'memory'
          | 'too_large'
          | 'not_submitted'
          | 'unconfirmed'
          | 'invalid_file'
          | 'closed'
          | 'archived';
      } & ({ action: 'pick'; picker: PickerKind } | { action: 'retry' | 'remove' }))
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

// Count only URLs still owned by drafts. Uploaded documents release theirs.
function availableBytes() {
  let bytes = residentBytes;
  for (const items of drafts().values()) {
    for (const item of items) {
      if (item.local?.url) bytes -= item.info.bytes;
    }
  }
  return Math.max(0, bytes);
}

function fitsDrafts(bytes: number) {
  return bytes <= availableBytes();
}

function memoryIssue() {
  return tr('Not enough attachment memory. Try fewer or smaller files.');
}

function animateAttachmentChange() {
  if (reduceMotion()) return;
  const fade = { type: 'easeInEaseOut', property: 'opacity' } as const;
  LayoutAnimation.configureNext({ duration: motion.fast, create: fade, delete: fade });
}

function release(item: DraftAttachment) {
  if ('media' in item) item.media.dispose();
  if (item.local) releaseLocal(item.local);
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
  if (additional.length) {
    update(owner, (items) => [
      ...items,
      ...additional.map((info) => ({ kind: 'ready' as const, key: ++nextKey, info })),
    ]);
  }
}

function patchAttempt(
  attempt: string,
  change: (item: Extract<DraftAttachment, { kind: 'uploading' }>) => DraftAttachment,
) {
  const owner = owners.get(attempt);
  if (!owner) return;
  update(owner, (items) => {
    const index = items.findIndex((item) => item.kind === 'uploading' && item.attempt === attempt);
    const item = items[index];
    if (item?.kind !== 'uploading') return items;
    const list = items.slice();
    list[index] = change(item);
    return list;
  });
}

host.on('ios.attachmentProgress', (data) => {
  const { attemptId, phase } = data as { attemptId: string; phase: 'uploading' | 'confirming' };
  patchAttempt(attemptId, (item) => ({ ...item, phase }));
});

function replacement(picker: Local['picker']) {
  if (picker === 'drop') return { action: 'pick' as const, picker: 'files' as const };
  return picker && picker !== 'camera'
    ? { action: 'pick' as const, picker }
    : { action: 'remove' as const };
}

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
      local.staged ?? local.url,
    );
  } catch (cause) {
    console.warn('Could not start attachment upload', cause);
    result = { kind: 'unconfirmed' };
  }
  patchAttempt(attempt, (current) => {
    const { key, info, local: preview, replyImageId } = current;
    if (result.kind === 'uploaded') {
      const { sessionId: target, ...record } = result.attachment;
      if (target === sessionId) {
        return {
          key,
          info: record,
          local: preview,
          video: current.video,
          replyImageId,
          kind: 'ready',
        };
      }
      console.warn('Host returned an attachment for a different session', target);
      result = { kind: 'unconfirmed' };
    }
    const reason =
      result.kind === 'rejected'
        ? result.reason
        : result.kind === 'cancelled'
          ? 'not_submitted'
          : result.kind;
    const recovery =
      reason === 'not_submitted' && preview
        ? { action: 'retry' as const }
        : replacement(
            reason === 'invalid_file' || reason === 'not_submitted' || reason === 'too_large'
              ? local.picker
              : undefined,
          );
    const keep = recovery.action === 'retry' || local.picker === 'camera';
    if (!keep && preview) releaseLocal(preview);
    return {
      key,
      info,
      replyImageId,
      kind: 'failed',
      reason,
      ...recovery,
      video: current.video,
      local: keep ? preview : undefined,
    };
  });
  owners.delete(attempt);
}

async function scanDocument() {
  const file = await iosAttachments.scanDocument();
  return file && lifecycle() === 'active' ? [file] : [];
}

export function createAttachmentComposer(
  rootId: string,
  sessionId: string,
  active: Accessor<boolean>,
  generation: Accessor<number | undefined>,
  dictating: Accessor<boolean>,
  previewKey: Accessor<number | undefined>,
) {
  const owner = conversationKey(rootId, sessionId);
  const picking = signal<PickerKind | null>(null);
  const scanAvailable = signal(false);
  effect(() => {
    if (!active() || lifecycle() !== 'active' || dictating() || picking() === 'scan') {
      scanAvailable.set(false);
      return;
    }
    let current = true;
    cleanup(() => {
      current = false;
    });
    void iosAttachments.scanAvailable().then(
      (available) => {
        if (current) scanAvailable.set(available);
      },
      (cause) => console.warn('Could not check document scanner availability', cause),
    );
  });
  let lease: object | undefined;
  function detach() {
    untracked(() =>
      update(owner, (items) =>
        items.map((item) => {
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
          if (item.local) releaseLocal(item.local);
          if (item.kind === 'failed' && item.action === 'retry') {
            return { ...item, ...replacement(item.local?.picker), local: undefined };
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
      if (untracked(picking) === 'scan') iosAttachments.cancelScan();
      detach();
    });
  });
  const items = () => draftAttachments(owner);
  // Release inline documents after preview. Staged files stay available for
  // local preview even when they exceed the remote preview limit.
  effect(() => {
    if (!active()) return;
    const current = previewKey();
    for (const item of items()) {
      if (
        item.kind !== 'ready' ||
        !item.local ||
        item.local.staged ||
        item.key === current ||
        isPreviewableImage(item.info.mimeType) ||
        isVideo(item.info.mimeType)
      )
        continue;
      releaseLocal(item.local);
      update(owner, (list) =>
        list.map((entry) => (entry === item ? { ...entry, local: undefined } : entry)),
      );
    }
  });
  const put = (item: DraftAttachment, replace?: number) => {
    update(owner, (items) => {
      if (replace === undefined) return [...items, item];
      return items.map((previous) => (previous.key === replace ? item : previous));
    });
  };
  const begin = (entry: LocalEntry, bound: number, replace?: number) => {
    const item = {
      ...entry,
      kind: 'uploading' as const,
      attempt: crypto.randomUUID(),
      phase: 'waiting' as const,
    };
    put(item, replace);
    void upload(owner, rootId, sessionId, bound, item);
  };
  function dropTarget(editable: Accessor<boolean>) {
    const offered = signal(0);
    const review = signal<DropReview | null>(null);
    const bound = computed(() =>
      active() && lifecycle() === 'active' && !picking() && editable() ? generation() : undefined,
    );
    const listening = () => bound() !== undefined && !review();
    const hovering = () => offered() > 0 && offered() <= pickerBatch;
    const leave = () => offered.set(0);
    effect(() => {
      bound();
      return () => {
        leave();
        untracked(review)?.cancel();
      };
    });

    effect(() => {
      if (offered() && listening() && offered() > pickerBatch)
        showToast(tr('Select up to {count} files at a time.', { count: pickerBatch }));
    });
    const enter = ({ mimeTypes }: { mimeTypes: string[] }) => {
      if (!listening()) return;
      offered.set(mimeTypes.length);
    };
    const stage = (files: DroppedFile[], readError: string) => {
      const connection = bound();
      const dropLease = lease;
      if (connection === undefined || review() || !dropLease) return;
      if (!files.length) return showToast(readError);
      if (files.length > pickerBatch)
        return showToast(tr('Select up to {count} files at a time.', { count: pickerBatch }));
      const accepted: File[] = [];
      for (const { file, name, status, size } of files) {
        if (!file && size !== undefined && size <= maxBytes) return showToast(memoryIssue());
        if (status === 'tooLarge' || !file || file.size > maxBytes) {
          showToast(tr('{name} exceeds 16 MiB', { name }));
          return;
        }
        accepted.push(file);
      }
      const bytes = accepted.reduce((total, file) => total + file.size, 0);
      if (!fitsDrafts(bytes)) return showToast(memoryIssue());
      const entries: DroppedEntry[] = [];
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
        console.warn('Could not stage attachments', cause);
        return showToast(readError);
      }

      // Until confirm takes this exact batch, no draft or Host call owns its URLs.
      const take = () => {
        if (review() !== pending) return false;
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
            if (!fitsDrafts(bytes)) {
              release();
              return showToast(memoryIssue());
            }
            animateAttachmentChange();
            for (const entry of entries) begin(entry, connection);
          }),
      };
      review.set(pending);
    };
    const receive = ({ files }: { files: DroppedFile[] }) => {
      leave();
      stage(files, tr('Could not read the dropped files.'));
    };
    const paste = ({ files, tooLarge, uris }: PasteEvent) => {
      if (!files.length && !tooLarge.length && !uris.length) return;
      const batch: DroppedFile[] = files.map((file) => ({ file, name: file.name, status: 'read' }));
      for (const { name, size } of tooLarge)
        batch.push({ file: null, name, size, status: 'tooLarge' });
      stage(batch, tr('Could not select attachments.'));
    };
    return { listening, hovering, enter, leave, receive, review, paste, pasteMaxSize: maxBytes };
  }

  const prepare = async (
    entry: Extract<DraftAttachment, { kind: 'preparing' | 'encodeFailed' }>,
    bound: number,
    started: object,
  ) => {
    const { key, media, picker } = entry;
    const current = () =>
      items().some((item) => item.key === key && 'media' in item && item.media === media);
    const replace = (next: DraftAttachment) => put(next, key);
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
      const file = media.video ? await media.encode() : media.photo();
      if (!current()) {
        if ('mime' in file) file.dispose();
        return;
      }
      if (!('mime' in file) && !fitsDrafts(file.size) && picker !== 'camera') {
        media.dispose();
        replace({ key, info, kind: 'failed', reason: 'memory', action: 'pick', picker });
        return;
      }
      const prepared = {
        key,
        video,
        info: {
          name: info.name,
          mimeType: 'mime' in file ? file.mime : file.type,
          bytes: file.size,
        },
        local: localFile(file, picker),
      };
      if (lease !== started) {
        replace({ ...prepared, kind: 'failed', reason: 'not_submitted', action: 'retry' });
      } else {
        begin(prepared, bound, key);
      }
      media.dispose();
    } catch (cause) {
      if (!current()) return;
      const code = (cause as { code?: string }).code;
      const tooLarge = code === 'too_large';
      if (code === 'memory' && !(picker === 'camera' && media.video)) {
        media.dispose();
        replace({ key, info, kind: 'failed', reason: 'memory', action: 'pick', picker });
      } else if (picker === 'camera' && media.video && (tooLarge || !video)) {
        replace({ key, info, video, media, picker, kind: 'captureFailed', tooLarge });
      } else if (video && !tooLarge) {
        replace({ ...entry, video, kind: 'encodeFailed' });
      } else {
        media.dispose();
        const reason = tooLarge ? 'too_large' : 'invalid_file';
        replace({ key, info, kind: 'failed', reason, action: 'pick', picker });
      }
    }
  };
  const pickerAvailable = () => active() && !dictating() && !picking();
  const canReplace = () => generation() !== undefined && pickerAvailable();
  const pick = async (picker: PickerKind, replace?: number) => {
    const bound = generation();
    const pickingLease = lease;
    if (bound === undefined || !pickingLease || !pickerAvailable()) return;
    if (picker === 'camera' && !fitsDrafts(maxBytes)) {
      showToast(memoryIssue());
      return;
    }
    const limit = replace === undefined && picker !== 'camera' ? pickerBatch : 1;
    if (picker === 'scan' && (!scanAvailable() || lifecycle() !== 'active')) {
      showToast(tr('Could not select attachments.'));
      return;
    }
    picking.set(picker);
    try {
      const valid = () =>
        active() &&
        lease === pickingLease &&
        generation() === bound &&
        (replace === undefined || items().some(({ key }) => key === replace));
      if (picker === 'photos' || picker === 'camera') {
        const selected = await iosAttachments.pickMedia(picker === 'camera', limit);
        if (selected.length && valid()) animateAttachmentChange();
        for (const media of selected) {
          if (picker !== 'camera' && !valid()) {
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
          put(item, target);
          void prepare(item, bound, pickingLease);
        }
        return;
      }
      const selected =
        picker === 'scan'
          ? await scanDocument()
          : await iosAttachments.pickFiles(limit, availableBytes());
      if (!valid()) {
        for (const file of selected) if ('mime' in file) file.dispose();
        return;
      }
      if (selected.length) animateAttachmentChange();
      for (const file of selected) {
        const key = replace ?? ++nextKey;
        if (!('mime' in file) && !fitsDrafts(file.size)) {
          put(
            {
              key,
              info: { name: file.name, mimeType: file.type, bytes: file.size },
              kind: 'failed',
              reason: 'memory',
              action: 'pick',
              picker,
            },
            replace,
          );
          continue;
        }
        begin(
          {
            key,
            info: {
              name: file.name,
              mimeType: 'mime' in file ? file.mime : file.type,
              bytes: file.size,
            },
            local: localFile(file, picker),
          },
          bound,
          replace,
        );
      }
    } catch (cause) {
      if (lease !== pickingLease) return;
      const code = (cause as { code?: string })?.code;
      if (code === 'batch_limit') {
        showToast(tr('Select up to {count} files at a time.', { count: limit }));
        return;
      }
      if (code === 'SCAN_TOO_LARGE') {
        showToast(tr('Scan up to 10 pages and 16 MiB at a time.'));
        return;
      }
      console.warn('Could not select attachments', cause);
      showToast(
        code === 'camera_unavailable'
          ? tr('Camera unavailable on this device')
          : code === 'camera_denied'
            ? tr('Camera access required')
            : tr('Could not select attachments.'),
      );
    } finally {
      picking.set(null);
    }
  };
  const draftImageIssue = (image: DraftImage) => {
    if (
      image.artifactId !== undefined &&
      items().some((item) => item.replyImageId === image.artifactId)
    )
      return tr('Already in draft');
    if (image.blob.size > maxBytes) return tr('{name} exceeds 16 MiB', { name: image.name });
    if (!fitsDrafts(image.blob.size)) return memoryIssue();
  };
  return {
    items,
    dropTarget,
    scanAvailable,
    picking: () => picking() !== null,
    draftImageIssue,
    addDraftImage(image: DraftImage) {
      if (
        !active() ||
        !lease ||
        picking() ||
        image.rootId !== rootId ||
        image.sessionId !== sessionId ||
        image.generation !== generation() ||
        draftImageIssue(image)
      )
        return false;
      animateAttachmentChange();
      begin(
        {
          key: ++nextKey,
          replyImageId: image.artifactId,
          info: { name: image.name, mimeType: image.blob.type, bytes: image.blob.size },
          local: { url: URL.createObjectURL(image.blob) },
        },
        image.generation,
      );
      return true;
    },
    canReplace,
    canPick: canReplace,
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
          begin(
            {
              key,
              info: item.info,
              local: item.local,
              video: item.video,
              replyImageId: item.replyImageId,
            },
            bound,
            key,
          );
        }
      }
    },
  };
}

export type AttachmentComposer = ReturnType<typeof createAttachmentComposer>;
