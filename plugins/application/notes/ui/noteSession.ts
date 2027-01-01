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

import { dailyNoteIdForDate } from '../../../shared/dailyNote.ts';
import type { WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';
import {
  computeIncomingDiffHighlights,
  joinFrontmatter,
  splitFrontmatter,
  updateFrontmatterTags,
  type DiffSummary,
  type RichDocNode,
} from './markdownCodec.ts';

export interface WorkspaceMarkdownFileTarget {
  readonly sessionId: string;
  readonly path: WorkspacePath;
  readonly parent: WorkspacePath | null;
  readonly title: string;
}

export type DocTarget =
  | { readonly kind: 'personal'; readonly id: string }
  | { readonly kind: 'workspace'; readonly target: WorkspaceMarkdownFileTarget };

export function renamedNoteId(id: string, title: string): string | null {
  const prefix = id.slice(0, id.lastIndexOf('/') + 1);
  const leaf = id.slice(prefix.length);
  if (/^\d{4}-\d\d-\d\d$/.test(leaf) && id === dailyNoteIdForDate(leaf)) return id;
  const clean = title.replace(/[/\\:<>"|?*\p{Cc}]+/gu, '-').replace(/^[.\s]+|[.\s]+$/g, '');
  const encoder = new TextEncoder();
  let remaining = Math.min(128, 512 - encoder.encode(prefix).length);
  let name = '';
  for (const ch of clean) {
    remaining -= encoder.encode(ch).length;
    if (remaining < 0) break;
    name += ch;
  }
  name = name.replace(/[.\s]+$/g, '');
  return name ? prefix + name : null;
}

export function docKeyOf(target: DocTarget): string {
  if (target.kind === 'personal') return `personal:${target.id}`;
  const p = target.target.path;
  const pathKey = 'bytesBase64' in p ? p.bytesBase64 : JSON.stringify(p);
  return `workspace:${target.target.sessionId}:${pathKey}`;
}

export interface SavedNoteDraft {
  readonly editVersion: number;
  readonly markdown: string;
  readonly baseVersion: string;
  readonly hasConflict: boolean;
  readonly error: string | null;
}

export interface RememberedTabEntry {
  readonly params: unknown;
  readonly target: DocTarget;
}

export interface DraftVault {
  nextVersion(): number;
  get(docKey: string): SavedNoteDraft | undefined;
  allDrafts(): readonly SavedNoteDraft[];
  registerLiveDraft(id: symbol, read: () => string | null): () => void;
  unregisterLiveDraft?(id: symbol): void;
  allLiveMarkdowns(): readonly string[];
  save(docKey: string, draft: SavedNoteDraft): void;
  clear(docKey: string, upToVersion?: number): void;
  getTab(tabKey: string): RememberedTabEntry | undefined;
  setTab(tabKey: string, entry: RememberedTabEntry): void;
  deleteTab(tabKey: string): void;
  forgetPersonal(ids: ReadonlySet<string>): void;
  trackPendingFlush(docKey: string, promise: Promise<unknown>): void;
  awaitPendingFlush(docKey: string): Promise<void>;
  migratePersonalId(fromId: string, toId: string): void;
  mergeInto(other: DraftVault): void;
}

export function createDraftVault(): DraftVault {
  let versionCounter = 0;
  const drafts = new Map<string, SavedNoteDraft>();
  const migratedTo = new Map<string, { targetKey: string; editVersion: number }>();
  const liveReaders = new Map<symbol, () => string | null>();
  let mergedTarget: DraftVault | null = null;
  const discardedThrough = new Map<string, number>();
  const rememberedTabs = new Map<string, RememberedTabEntry>();
  const pendingFlushes = new Map<string, Set<Promise<void>>>();

  const nextVersion = (): number => {
    versionCounter += 1;
    return versionCounter;
  };

  const get = (docKey: string): SavedNoteDraft | undefined => drafts.get(docKey);
  const allDrafts = (): readonly SavedNoteDraft[] => Array.from(drafts.values());
  const unregisterLiveDraft = (id: symbol): void => {
    liveReaders.delete(id);
    mergedTarget?.unregisterLiveDraft?.(id);
  };
  const registerLiveDraft = (id: symbol, read: () => string | null): (() => void) => {
    if (mergedTarget) return mergedTarget.registerLiveDraft(id, read);
    liveReaders.set(id, read);
    return () => {
      unregisterLiveDraft(id);
    };
  };
  const allLiveMarkdowns = (): readonly string[] => {
    const out: string[] = [];
    for (const draft of drafts.values()) out.push(draft.markdown);
    for (const read of liveReaders.values()) {
      try {
        const md = read();
        if (md) out.push(md);
      } catch {
        // Ignore detached editor readers.
      }
    }
    return out;
  };

  const save = (docKey: string, draft: SavedNoteDraft): void => {
    if (draft.editVersion > versionCounter) versionCounter = draft.editVersion;
    const floor = discardedThrough.get(docKey) ?? 0;
    if (draft.editVersion <= floor) return;
    const existing = drafts.get(docKey);
    if (!existing || existing.editVersion <= draft.editVersion) {
      drafts.set(docKey, draft);
    }
  };

  const clear = (docKey: string, upToVersion?: number): void => {
    const floor = upToVersion ?? nextVersion();
    const prevFloor = discardedThrough.get(docKey) ?? 0;
    if (floor > prevFloor) discardedThrough.set(docKey, floor);
    const existing = drafts.get(docKey);
    if (existing && (upToVersion === undefined || existing.editVersion <= upToVersion)) {
      drafts.delete(docKey);
    }
    // Forward only the exact pre-move editVersion across a migration hop so reusing
    // an old note ID with a newer editVersion never clears the archived note's draft.
    if (upToVersion !== undefined) {
      let curKey = docKey;
      const visited = new Set<string>([curKey]);
      while (true) {
        const hop = migratedTo.get(curKey);
        if (!hop || hop.editVersion !== upToVersion || visited.has(hop.targetKey)) break;
        migratedTo.delete(curKey);
        visited.add(hop.targetKey);
        curKey = hop.targetKey;
        const moved = drafts.get(curKey);
        if (moved && moved.editVersion <= upToVersion) {
          drafts.delete(curKey);
        }
      }
    }
  };

  const getTab = (tabKey: string): RememberedTabEntry | undefined => rememberedTabs.get(tabKey);
  const setTab = (tabKey: string, entry: RememberedTabEntry): void => {
    rememberedTabs.set(tabKey, entry);
  };
  const deleteTab = (tabKey: string): void => {
    rememberedTabs.delete(tabKey);
  };

  const trackPendingFlush = (docKey: string, promise: Promise<unknown>): void => {
    if (mergedTarget) {
      mergedTarget.trackPendingFlush(docKey, promise);
      return;
    }
    const settled = promise.then(
      () => undefined,
      () => undefined,
    );
    let set = pendingFlushes.get(docKey);
    if (!set) {
      set = new Set();
      pendingFlushes.set(docKey, set);
    }
    set.add(settled);
    void settled.finally(() => {
      const cur = pendingFlushes.get(docKey);
      if (!cur) return;
      cur.delete(settled);
      if (cur.size === 0) pendingFlushes.delete(docKey);
    });
  };

  const awaitPendingFlush = async (docKey: string): Promise<void> => {
    if (mergedTarget) {
      await mergedTarget.awaitPendingFlush(docKey);
      return;
    }
    while (true) {
      const set = pendingFlushes.get(docKey);
      if (!set || set.size === 0) return;
      await Promise.all(Array.from(set));
    }
  };

  const migratePersonalId = (fromId: string, toId: string): void => {
    if (fromId === toId) return;
    const oldKey = docKeyOf({ kind: 'personal', id: fromId });
    const newTarget: DocTarget = { kind: 'personal', id: toId };
    const newKey = docKeyOf(newTarget);
    const existing = drafts.get(oldKey);
    if (existing) {
      drafts.delete(oldKey);
      // Keep original editVersion so newer live edits still win over vault snapshots,
      // while flooring oldKey at existing.editVersion so late pre-move save replies cannot resurrect A.
      const prevOldFloor = discardedThrough.get(oldKey) ?? 0;
      if (existing.editVersion > prevOldFloor) {
        discardedThrough.set(oldKey, existing.editVersion);
      }
      const prevNewFloor = discardedThrough.get(newKey) ?? 0;
      if (prevNewFloor >= existing.editVersion) {
        discardedThrough.delete(newKey);
      }
      migratedTo.set(oldKey, { targetKey: newKey, editVersion: existing.editVersion });
      drafts.set(newKey, existing);
    }
    const pending = pendingFlushes.get(oldKey);
    if (pending) {
      pendingFlushes.delete(oldKey);
      for (const p of pending) {
        trackPendingFlush(newKey, p);
      }
    }
    for (const [tabKey, entry] of rememberedTabs) {
      if (entry.target.kind === 'personal' && entry.target.id === fromId) {
        rememberedTabs.set(tabKey, { ...entry, target: newTarget });
      }
    }
  };

  const mergeInto = (other: DraftVault): void => {
    for (const [key, floor] of discardedThrough) {
      other.clear(key, floor);
    }
    for (const [key, draft] of drafts) {
      other.save(key, draft);
    }
    for (const [tabKey, entry] of rememberedTabs) {
      other.setTab(tabKey, entry);
    }
    for (const [key, set] of pendingFlushes) {
      for (const p of set) {
        other.trackPendingFlush(key, p);
      }
    }
    pendingFlushes.clear();
    mergedTarget = other;
    for (const [id, read] of liveReaders) {
      other.registerLiveDraft(id, read);
    }
    liveReaders.clear();
  };

  return {
    nextVersion,
    get,
    allDrafts,
    registerLiveDraft,
    unregisterLiveDraft,
    allLiveMarkdowns,
    save,
    clear,
    getTab,
    setTab,
    deleteTab,
    forgetPersonal(ids) {
      for (const [tab, entry] of rememberedTabs) {
        if (entry.target.kind === 'personal' && ids.has(entry.target.id)) deleteTab(tab);
      }
      for (const id of ids) {
        const key = docKeyOf({ kind: 'personal', id });
        if (drafts.has(key) || pendingFlushes.has(key)) clear(key);
      }
    },
    trackPendingFlush,
    awaitPendingFlush,
    migratePersonalId,
    mergeInto,
  };
}

export type SaveState =
  | { readonly kind: 'clean' }
  | { readonly kind: 'dirty'; readonly editVersion: number }
  | {
      readonly kind: 'conflict';
      readonly editVersion: number;
      readonly externalText: string;
      readonly externalVersion: string;
      readonly diff: DiffSummary;
    };

type InflightSaveOutcome =
  | { readonly kind: 'clean'; readonly version: string }
  | { readonly kind: 'retry'; readonly version: string }
  | { readonly kind: 'failed' };

export type ApplyFrontmatterResult = 'saved' | 'queued' | 'conflict' | 'failed' | 'aborted';

export interface LoadedDoc {
  readonly token: symbol;
  target: DocTarget;
  docKey: string;
  version: string;
  diskText: string;
  frontmatter: string;
  hasBom: boolean;
  frontmatterGap: string;
  rawDraft: string | null;
  lastSavedDocJson: string;
  /** Non-null iff `splitFrontmatter(diskText).body` represents the exact body of that ProseMirror docJson. */
  diskBodyDocJson: string | null;
  save: SaveState;
  error: string | null;
  inflightSave: {
    readonly editVersion: number;
    readonly markdown: string;
    readonly expectedVersion: string;
    readonly docKey: string;
    readonly promise: Promise<InflightSaveOutcome>;
  } | null;
  pendingExternalLoad: symbol | null;
  watchReadSeq: number;
  pendingWatch: { readonly seq: number; readonly revision: string } | null;
  stopWatch: () => void;
}

export type ReadWorkspaceResult =
  | { readonly kind: 'text'; readonly text: string; readonly version: string }
  | { readonly kind: 'absent' }
  | { readonly kind: 'unsupported'; readonly label: string };

export type SaveResult =
  | { readonly kind: 'saved'; readonly version: string; readonly diskText: string }
  | { readonly kind: 'conflict'; readonly externalText: string; readonly externalVersion: string }
  | { readonly kind: 'not_found' };

export interface NotesSessionBackend {
  vault(): DraftVault;
  readPersonal(id: string): Promise<{ id: string; content: string; revision: string } | null>;
  createPersonal(
    title: string,
    content: string,
    folder?: string,
    explicitId?: string,
  ): Promise<{ id: string; content: string; revision: string }>;
  savePersonal(id: string, content: string, expectedRevision: string): Promise<SaveResult>;
  deletePersonal(id: string): Promise<void>;
  firstPersonalId(): string | undefined;
  readWorkspace(target: WorkspaceMarkdownFileTarget): Promise<ReadWorkspaceResult>;
  saveWorkspace(
    target: WorkspaceMarkdownFileTarget,
    content: string,
    expectedVersion: string,
  ): Promise<SaveResult>;
  watchWorkspace(
    target: WorkspaceMarkdownFileTarget,
    isActive: () => boolean,
    onExternal: (text: string, version: string) => void,
  ): () => void;
}

export interface NotesEditorBridge {
  loadMarkdown(
    fullMarkdown: string,
    isValid: () => boolean,
    isRestoredDraft: boolean,
  ): Promise<{ applied: boolean; frontmatter: string; docJson: string }>;
  clear(): void;
  getDocNode(): RichDocNode;
  getDocJson(): string;
  serializeBody(): string;
  paintHighlights(diff: DiffSummary | null): void;
  onExternalApplied?(doc: LoadedDoc, beforeText: string, afterText: string): void;
  onUserEdited?(): void;
}

export interface NotesSessionSnapshot {
  readonly doc: LoadedDoc | null;
  readonly loading: boolean;
  readonly openError: string | null;
}

export type NotesSessionMessage =
  | 'Untitled'
  | 'File not found: {title}'
  | 'Cannot edit {title} ({reason}).'
  | 'Unable to read Markdown file.'
  | 'This note no longer exists.'
  | 'Unable to open note.'
  | 'Unable to create note.'
  | 'Unable to delete note.'
  | 'This note was deleted.'
  | 'Note no longer exists on Host.'
  | 'Unable to save note.'
  | 'Unable to save Markdown file.';

export type NotesSessionTranslate = (
  key: NotesSessionMessage,
  values?: Readonly<Record<string, string | number>>,
) => string;

const defaultSessionTranslate: NotesSessionTranslate = (key, values) => {
  if (!values) return key;
  return key.replace(/\{(\w+)\}/g, (_, name: string) =>
    values[name] !== undefined ? String(values[name]) : `{${name}}`,
  );
};

export function createNotesDocSession(options: {
  backend: NotesSessionBackend;
  editor: NotesEditorBridge;
  onChange: (snapshot: NotesSessionSnapshot) => void;
  autosaveDelayMs?: number;
  translate?: NotesSessionTranslate;
}) {
  const { backend, editor, onChange } = options;
  const autosaveDelayMs = options.autosaveDelayMs ?? 500;
  const t = options.translate ?? defaultSessionTranslate;

  let alive = true;
  let current: LoadedDoc | null = null;
  let opening: { readonly token: symbol; target: DocTarget | null } | null = null;
  let openSeq = 0;
  let openError: string | null = null;
  let composing = false;
  let pendingExternal: {
    readonly docToken: symbol;
    readonly text: string;
    readonly version: string;
    readonly watchSeq?: number;
  } | null = null;
  let saveTimer: ReturnType<typeof setTimeout> | null = null;

  const emit = () => {
    if (!alive) return;
    onChange({ doc: current, loading: opening !== null, openError });
  };

  const clearSaveTimer = () => {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
    }
  };

  const serializeCurrentMarkdown = (doc: LoadedDoc): string => {
    if (doc.rawDraft !== null) return doc.rawDraft;
    const body =
      doc.diskBodyDocJson !== null && editor.getDocJson() === doc.diskBodyDocJson
        ? splitFrontmatter(doc.diskText).body
        : editor.serializeBody();
    const joined = joinFrontmatter(doc.frontmatter, `${doc.frontmatterGap}${body}`);
    return doc.hasBom && !joined.startsWith('\uFEFF') ? `\uFEFF${joined}` : joined;
  };

  const liveDraftToken = Symbol('live-note-session');
  const unregisterLiveDraft = backend
    .vault()
    .registerLiveDraft(liveDraftToken, () =>
      alive && current && current.save.kind !== 'clean' ? serializeCurrentMarkdown(current) : null,
    );

  const scheduleSave = () => {
    clearSaveTimer();
    saveTimer = setTimeout(() => {
      saveTimer = null;
      void flushSave();
    }, autosaveDelayMs);
  };

  const applyExternalUpdate = (
    doc: LoadedDoc,
    nextText: string,
    nextVersion: string,
    watchSeq?: number,
  ) => {
    if (!alive || current !== doc) return;
    if (nextVersion === doc.version) {
      doc.pendingExternalLoad = null;
      if (
        pendingExternal &&
        pendingExternal.docToken === doc.token &&
        pendingExternal.version === nextVersion
      ) {
        pendingExternal = null;
      }
      return;
    }
    if (composing) {
      pendingExternal = {
        docToken: doc.token,
        text: nextText,
        version: nextVersion,
        ...(watchSeq !== undefined ? { watchSeq } : {}),
      };
      return;
    }
    const localMd = serializeCurrentMarkdown(doc);
    // Own in-flight save echoed via watch after user already typed/undid newer edits:
    // advance base version without clobbering or raising a spurious conflict on newer local edits.
    const isRaw = doc.rawDraft !== null;
    const eqText = (a: string, b: string) => (isRaw ? a === b : a.trimEnd() === b.trimEnd());
    if (
      doc.inflightSave &&
      eqText(nextText, doc.inflightSave.markdown) &&
      !eqText(nextText, localMd)
    ) {
      doc.pendingExternalLoad = null;
      doc.version = nextVersion;
      doc.diskText = nextText;
      // diskText advanced to the in-flight save while the editor holds newer/undone local edits,
      // so diskText's body no longer matches lastSavedDocJson.
      doc.diskBodyDocJson = null;
      emit();
      return;
    }
    if (eqText(nextText, localMd)) {
      doc.pendingExternalLoad = null;
      doc.version = nextVersion;
      doc.diskText = nextText;
      doc.hasBom = nextText.startsWith('\uFEFF');
      doc.frontmatterGap = '';
      doc.lastSavedDocJson = editor.getDocJson();
      doc.diskBodyDocJson = isRaw ? null : doc.lastSavedDocJson;
      if (doc.save.kind !== 'clean') {
        backend.vault().clear(doc.docKey, doc.save.editVersion);
      }
      doc.save = { kind: 'clean' };
      doc.error = null;
      editor.paintHighlights(null);
      emit();
      return;
    }
    if (doc.save.kind === 'clean') {
      const loadToken = Symbol('external-load');
      doc.pendingExternalLoad = loadToken;
      void editor
        .loadMarkdown(
          nextText,
          () =>
            alive &&
            current === doc &&
            doc.save.kind === 'clean' &&
            doc.pendingExternalLoad === loadToken,
          false,
        )
        .then((res) => {
          if (!alive || current !== doc || doc.pendingExternalLoad !== loadToken) return;
          doc.pendingExternalLoad = null;
          if (!res.applied) {
            // User started editing the previous revision while nextText was hydrating: enter conflict.
            if (doc.save.kind !== 'clean') applyExternalUpdate(doc, nextText, nextVersion);
            return;
          }
          const previousText = doc.diskText;
          doc.version = nextVersion;
          doc.diskText = nextText;
          doc.frontmatter = res.frontmatter;
          doc.hasBom = nextText.startsWith('\uFEFF');
          doc.frontmatterGap = '';
          doc.rawDraft = null;
          doc.lastSavedDocJson = res.docJson;
          doc.diskBodyDocJson = res.docJson;
          doc.error = null;
          editor.paintHighlights(null);
          emit();
          if (previousText !== nextText) {
            editor.onExternalApplied?.(doc, previousText, nextText);
          }
        });
      return;
    }
    doc.pendingExternalLoad = null;
    const diff = computeIncomingDiffHighlights(editor.getDocNode(), localMd, nextText);
    doc.save = {
      kind: 'conflict',
      editVersion: doc.save.editVersion,
      externalText: nextText,
      externalVersion: nextVersion,
      diff,
    };
    editor.paintHighlights(diff);
    emit();
  };

  const flushSave = async (): Promise<boolean> => {
    clearSaveTimer();
    const doc = current;
    if (!doc) return true;
    let saveState: SaveState = doc.save;
    if (saveState.kind === 'conflict') return false;
    if (saveState.kind === 'clean') return true;
    if (opening !== null) return false;

    while (doc.inflightSave) {
      const prev = await doc.inflightSave.promise;
      if (!alive || current !== doc) return true;
      saveState = current.save;
      if (saveState.kind === 'clean') return true;
      if (saveState.kind === 'conflict') return false;
      if (opening !== null) return false;
      if (prev.kind === 'failed') return false;
      clearSaveTimer();
    }

    const savingVersion = saveState.editVersion;
    const savingDocJson = editor.getDocJson();
    const savingRaw = doc.rawDraft !== null;
    const savingFrontmatterGap = doc.frontmatterGap;
    const savingHasBom = doc.hasBom;
    const text = serializeCurrentMarkdown(doc);
    const expectedVersion = doc.version;
    const saveStartWatchSeq = doc.watchReadSeq;
    const savingDocKey = doc.docKey;
    const vault = backend.vault();
    let resolveInflight!: (outcome: InflightSaveOutcome) => void;
    const inflightPromise = new Promise<InflightSaveOutcome>((resolve) => {
      resolveInflight = resolve;
    });
    const inflight = {
      editVersion: savingVersion,
      markdown: text,
      expectedVersion,
      docKey: savingDocKey,
      promise: inflightPromise,
    };
    doc.inflightSave = inflight;
    let outcome: InflightSaveOutcome = { kind: 'failed' };

    const recordFailedDraft = (hasConflict: boolean, errorMsg: string | null) => {
      vault.save(doc.docKey, {
        editVersion: savingVersion,
        markdown: text,
        baseVersion: expectedVersion,
        hasConflict,
        error: errorMsg,
      });
    };

    try {
      const result =
        doc.target.kind === 'personal'
          ? await backend.savePersonal(doc.target.id, text, expectedVersion)
          : await backend.saveWorkspace(doc.target.target, text, expectedVersion);

      if (doc.inflightSave === inflight) doc.inflightSave = null;

      if (result.kind === 'saved') {
        vault.clear(doc.docKey, savingVersion);
        doc.version = result.version;
        doc.diskText = result.diskText;
        if (
          doc.pendingWatch &&
          (doc.pendingWatch.seq <= saveStartWatchSeq ||
            doc.pendingWatch.revision === result.version)
        ) {
          doc.watchReadSeq += 1;
          doc.pendingWatch = null;
        }
        if (
          pendingExternal &&
          pendingExternal.docToken === doc.token &&
          (pendingExternal.version === result.version ||
            pendingExternal.version === expectedVersion ||
            (pendingExternal.watchSeq !== undefined &&
              pendingExternal.watchSeq <= saveStartWatchSeq))
        ) {
          pendingExternal = null;
        }
        doc.diskBodyDocJson = savingRaw ? null : savingDocJson;
        if (doc.hasBom === savingHasBom) {
          doc.hasBom = result.diskText.startsWith('\uFEFF');
        }
        if (
          doc.frontmatterGap !== '' &&
          savingFrontmatterGap === doc.frontmatterGap &&
          splitFrontmatter(result.diskText).frontmatter !== ''
        ) {
          doc.frontmatterGap = '';
        }
        if (!alive || current !== doc) {
          outcome = { kind: 'clean', version: result.version };
          return true;
        }
        doc.lastSavedDocJson = savingDocJson;
        doc.error = null;
        const currentSave: SaveState = current.save;
        const matchesSaved =
          doc.rawDraft !== null
            ? doc.rawDraft === text
            : editor.getDocJson() === savingDocJson && serializeCurrentMarkdown(doc) === text;
        if (
          matchesSaved &&
          (currentSave.kind === 'clean' ||
            (currentSave.kind === 'dirty' && currentSave.editVersion === savingVersion))
        ) {
          doc.save = { kind: 'clean' };
          emit();
          outcome = { kind: 'clean', version: result.version };
          return true;
        }
        if (currentSave.kind === 'clean') {
          doc.save = { kind: 'dirty', editVersion: vault.nextVersion() };
        }
        if (doc.save.kind === 'dirty') {
          scheduleSave();
        }
        emit();
        outcome = { kind: 'retry', version: result.version };
        return false;
      }

      if (result.kind === 'conflict') {
        if (result.externalVersion === doc.version && doc.version !== expectedVersion) {
          if (alive && current === doc && doc.save.kind === 'dirty') {
            scheduleSave();
          }
          outcome = { kind: 'retry', version: doc.version };
          return false;
        }
        recordFailedDraft(true, null);
        if (alive && current === doc) {
          applyExternalUpdate(doc, result.externalText, result.externalVersion);
        }
        return false;
      }

      if (doc.docKey !== savingDocKey) {
        if (alive && current === doc && doc.save.kind === 'dirty') {
          scheduleSave();
        }
        outcome = { kind: 'retry', version: doc.version };
        return false;
      }
      const msg = t('Note no longer exists on Host.');
      recordFailedDraft(false, msg);
      if (alive && current === doc) {
        doc.error = msg;
        emit();
      }
      return false;
    } catch (reason) {
      if (doc.inflightSave === inflight) doc.inflightSave = null;
      const msg =
        reason instanceof Error
          ? reason.message
          : doc.target.kind === 'personal'
            ? t('Unable to save note.')
            : t('Unable to save Markdown file.');
      recordFailedDraft(false, msg);
      if (alive && current === doc) {
        doc.error = msg;
        emit();
      }
      return false;
    } finally {
      if (doc.inflightSave === inflight) doc.inflightSave = null;
      resolveInflight(outcome);
    }
  };

  const commitLoaded = async (
    attempt: { readonly token: symbol; target: DocTarget | null },
    target: DocTarget,
    diskText: string,
    diskVersion: string,
  ): Promise<LoadedDoc | null> => {
    const docKey = docKeyOf(target);
    const vault = backend.vault();
    const draft = vault.get(docKey);
    const restoreDraft = Boolean(draft && draft.markdown.trimEnd() !== diskText.trimEnd());
    const markdownToLoad = restoreDraft ? draft!.markdown : diskText;

    const loaded = await editor.loadMarkdown(
      markdownToLoad,
      () => alive && opening === attempt,
      restoreDraft,
    );
    if (!loaded.applied || !alive || opening !== attempt) return null;

    current?.stopWatch();
    opening = null;
    openError = null;
    pendingExternal = null;

    let save: SaveState = { kind: 'clean' };
    let baseVersion = diskVersion;
    let docError: string | null = null;
    let highlights: DiffSummary | null = null;

    if (restoreDraft && draft) {
      baseVersion = draft.baseVersion || diskVersion;
      docError = draft.error;
      if (draft.hasConflict || (draft.baseVersion && draft.baseVersion !== diskVersion)) {
        const diff = computeIncomingDiffHighlights(editor.getDocNode(), draft.markdown, diskText);
        save = {
          kind: 'conflict',
          editVersion: draft.editVersion,
          externalText: diskText,
          externalVersion: diskVersion,
          diff,
        };
        highlights = diff;
      } else {
        save = { kind: 'dirty', editVersion: draft.editVersion };
      }
    } else if (draft) {
      vault.clear(docKey, draft.editVersion);
    }

    const nextDoc: LoadedDoc = {
      token: Symbol('note-doc'),
      target,
      docKey,
      version: baseVersion,
      diskText,
      frontmatter: loaded.frontmatter,
      hasBom: (restoreDraft ? draft!.markdown : diskText).startsWith('\uFEFF'),
      frontmatterGap: '',
      rawDraft: null,
      lastSavedDocJson: restoreDraft ? '' : loaded.docJson,
      diskBodyDocJson: restoreDraft ? null : loaded.docJson,
      save,
      error: docError,
      inflightSave: null,
      pendingExternalLoad: null,
      watchReadSeq: 0,
      pendingWatch: null,
      stopWatch: () => undefined,
    };

    current = nextDoc;
    editor.paintHighlights(highlights);

    if (target.kind === 'workspace') {
      nextDoc.stopWatch = backend.watchWorkspace(
        target.target,
        () => alive && current === nextDoc,
        (extText, extVersion) => {
          if (!alive || current !== nextDoc) return;
          if (extVersion === nextDoc.version) {
            nextDoc.pendingExternalLoad = null;
            return;
          }
          applyExternalUpdate(nextDoc, extText, extVersion);
        },
      );
    }

    emit();
    return nextDoc;
  };

  const openWorkspace = async (target: WorkspaceMarkdownFileTarget): Promise<boolean> => {
    if (!alive) return false;
    const seq = ++openSeq;
    if (!(await flushSave())) return false;
    if (!alive || seq !== openSeq) return false;
    const attempt: { readonly token: symbol; target: DocTarget | null } = {
      token: Symbol('open'),
      target: { kind: 'workspace', target },
    };
    opening = attempt;
    openError = null;
    emit();
    try {
      await backend.vault().awaitPendingFlush(docKeyOf({ kind: 'workspace', target }));
      if (!alive || opening !== attempt) return false;
      const view = await backend.readWorkspace(target);
      if (!alive || opening !== attempt) return false;
      if (view.kind === 'text') {
        const committed = await commitLoaded(
          attempt,
          { kind: 'workspace', target },
          view.text,
          view.version,
        );
        return committed !== null;
      }
      opening = null;
      openError =
        view.kind === 'absent'
          ? t('File not found: {title}', { title: target.title })
          : t('Cannot edit {title} ({reason}).', { title: target.title, reason: view.label });
      emit();
      return false;
    } catch (reason) {
      if (alive && opening === attempt) {
        opening = null;
        openError = reason instanceof Error ? reason.message : t('Unable to read Markdown file.');
        emit();
      }
      return false;
    }
  };

  const openPersonal = async (id?: string): Promise<boolean> => {
    if (!alive) return false;
    const seq = ++openSeq;
    const explicitId = id?.trim() || undefined;
    if (
      explicitId &&
      opening === null &&
      current &&
      current.target.kind === 'personal' &&
      current.target.id === explicitId
    ) {
      if (openError !== null) {
        openError = null;
        emit();
      }
      return true;
    }
    if (!(await flushSave())) return false;
    if (!alive || seq !== openSeq) return false;
    const initialTargetId = explicitId ?? backend.firstPersonalId();
    const attempt: { readonly token: symbol; target: DocTarget | null } = {
      token: Symbol('open'),
      target: initialTargetId ? { kind: 'personal', id: initialTargetId } : null,
    };
    opening = attempt;
    openError = null;
    emit();
    try {
      if (initialTargetId) {
        await backend
          .vault()
          .awaitPendingFlush(docKeyOf({ kind: 'personal', id: initialTargetId }));
        if (!alive || opening !== attempt) return false;
      }
      let resolvedId: string;
      let content: string;
      let revision: string;
      if (explicitId) {
        const doc = await backend.readPersonal(explicitId);
        if (!alive || opening !== attempt) return false;
        if (!doc) {
          backend.vault().clear(docKeyOf({ kind: 'personal', id: explicitId }));
          opening = null;
          openError = t('This note no longer exists.');
          emit();
          return false;
        }
        resolvedId = doc.id;
        content = doc.content;
        revision = doc.revision;
      } else if (initialTargetId) {
        const doc = await backend.readPersonal(initialTargetId);
        if (!alive || opening !== attempt) return false;
        if (doc) {
          resolvedId = doc.id;
          content = doc.content;
          revision = doc.revision;
        } else {
          const untitled = t('Untitled');
          const created = await backend.createPersonal(untitled, `# ${untitled}\n\n`);
          if (!alive || opening !== attempt) return false;
          resolvedId = created.id;
          content = created.content;
          revision = created.revision;
        }
      } else {
        const untitled = t('Untitled');
        const created = await backend.createPersonal(untitled, `# ${untitled}\n\n`);
        if (!alive || opening !== attempt) return false;
        resolvedId = created.id;
        content = created.content;
        revision = created.revision;
      }
      attempt.target = { kind: 'personal', id: resolvedId };
      const committed = await commitLoaded(
        attempt,
        { kind: 'personal', id: resolvedId },
        content,
        revision,
      );
      return committed !== null;
    } catch (reason) {
      if (alive && opening === attempt) {
        opening = null;
        openError = reason instanceof Error ? reason.message : t('Unable to open note.');
        emit();
      }
      return false;
    }
  };

  const createPersonal = async (
    title = t('Untitled'),
    folder?: string,
    explicitId?: string,
  ): Promise<boolean> => {
    if (!alive) return false;
    const seq = ++openSeq;
    if (!(await flushSave())) return false;
    if (!alive || seq !== openSeq) return false;
    try {
      const created = await backend.createPersonal(title, `# ${title}\n\n`, folder, explicitId);
      if (!alive || seq !== openSeq) return false;
      return await openPersonal(created.id);
    } catch (reason) {
      if (alive) {
        openError = reason instanceof Error ? reason.message : t('Unable to create note.');
        emit();
      }
      return false;
    }
  };

  const closeDeletedDoc = (doc: LoadedDoc) => {
    clearSaveTimer();
    backend.vault().clear(doc.docKey);
    doc.stopWatch();
    current = null;
    pendingExternal = null;
    editor.paintHighlights(null);
    editor.clear();
  };

  const deleteCurrentPersonal = async (): Promise<boolean> => {
    const doc = current;
    if (!doc || doc.target.kind !== 'personal') return false;
    const deletingId = doc.target.id;
    try {
      await backend.deletePersonal(deletingId);
      if (!alive || (current && current !== doc)) return true;
      if (current === doc) closeDeletedDoc(doc);
      openError = null;
      emit();
      // If user already started opening another doc while delete was in flight, let it finish.
      if (opening !== null) return true;
      const nextId = backend.firstPersonalId();
      if (nextId) return await openPersonal(nextId);
      return true;
    } catch (reason) {
      if (alive && current === doc) {
        doc.error = reason instanceof Error ? reason.message : t('Unable to delete note.');
        emit();
      }
      return false;
    }
  };

  const handlePersonalWatchChanged = (id: string, revision: string) => {
    const doc = current;
    if (!alive || !doc || doc.target.kind !== 'personal' || doc.target.id !== id) return;
    if (revision === doc.version) {
      doc.watchReadSeq += 1;
      doc.pendingWatch = null;
      doc.pendingExternalLoad = null;
      if (pendingExternal && pendingExternal.docToken === doc.token) {
        pendingExternal = null;
      }
      return;
    }
    const readSeq = ++doc.watchReadSeq;
    doc.pendingWatch = { seq: readSeq, revision };
    void backend.readPersonal(id).then((fresh) => {
      if (!alive || current !== doc || doc.watchReadSeq !== readSeq) return;
      if (doc.pendingWatch?.seq === readSeq) {
        doc.pendingWatch = null;
      }
      if (!fresh) return;
      if (fresh.revision === doc.version) {
        doc.pendingExternalLoad = null;
        return;
      }
      applyExternalUpdate(doc, fresh.content, fresh.revision, readSeq);
    });
  };

  const handlePersonalWatchMoved = (fromId: string, toId: string, revision: string) => {
    if (fromId === toId) return;
    const newTarget: DocTarget = { kind: 'personal', id: toId };
    const newKey = docKeyOf(newTarget);
    backend.vault().migratePersonalId(fromId, toId);
    if (!alive) return;
    if (opening?.target?.kind === 'personal' && opening.target.id === fromId) {
      opening = null;
      void openPersonal(toId);
      return;
    }
    const doc = current;
    if (!doc || doc.target.kind !== 'personal' || doc.target.id !== fromId) return;
    doc.target = newTarget;
    doc.docKey = newKey;
    if (doc.error === t('Note no longer exists on Host.')) {
      doc.error = null;
    }
    if (doc.save.kind === 'dirty') {
      scheduleSave();
    }
    emit();
    doc.watchReadSeq += 1;
    doc.pendingWatch = null;
    // Never advance doc.version without reading the moved body; if a patch preceded
    // the move, fetch the new revision from toId so clean-reload or conflict runs.
    if (revision !== doc.version) {
      handlePersonalWatchChanged(toId, revision);
    }
  };

  const handlePersonalWatchDeleted = (id: string, folder = false) => {
    if (!alive) return;
    const removed = (target: DocTarget | null | undefined) =>
      target?.kind === 'personal' && (folder ? target.id.startsWith(id + '/') : target.id === id);
    const cancelled = removed(opening?.target);
    if (cancelled) opening = null;
    const doc = current;
    const closed = doc && removed(doc.target);
    if (closed) closeDeletedDoc(doc);
    if (!closed && !cancelled) return;
    openError = folder ? null : t('This note was deleted.');
    emit();
    if (folder && closed && !opening) {
      const next = backend.firstPersonalId();
      if (next) void openPersonal(next);
    }
  };

  const resolveConflict = (acceptExternal: boolean) => {
    const doc = current;
    if (!alive || !doc || doc.save.kind !== 'conflict') return;
    const { editVersion, externalText, externalVersion } = doc.save;
    editor.paintHighlights(null);
    if (acceptExternal) {
      const loadToken = Symbol('accept-external');
      doc.pendingExternalLoad = loadToken;
      backend.vault().clear(doc.docKey);
      doc.save = { kind: 'clean' };
      doc.error = null;
      emit();
      void editor
        .loadMarkdown(
          externalText,
          () =>
            alive &&
            current === doc &&
            doc.save.kind === 'clean' &&
            doc.pendingExternalLoad === loadToken,
          false,
        )
        .then((res) => {
          if (!alive || current !== doc || doc.pendingExternalLoad !== loadToken) return;
          doc.pendingExternalLoad = null;
          if (!res.applied) {
            if (doc.save.kind !== 'clean') applyExternalUpdate(doc, externalText, externalVersion);
            return;
          }
          doc.version = externalVersion;
          doc.diskText = externalText;
          doc.frontmatter = res.frontmatter;
          doc.hasBom = externalText.startsWith('\uFEFF');
          doc.frontmatterGap = '';
          doc.rawDraft = null;
          doc.lastSavedDocJson = res.docJson;
          doc.diskBodyDocJson = res.docJson;
          emit();
        });
    } else {
      doc.version = externalVersion;
      doc.save = { kind: 'dirty', editVersion };
      emit();
      void flushSave();
    }
  };

  const markEditorUpdated = (currentDocJson: string) => {
    const doc = current;
    if (!alive || !doc || opening !== null) return;
    if (currentDocJson === doc.lastSavedDocJson && !doc.inflightSave) {
      if (doc.save.kind === 'dirty') {
        const v = backend.vault().nextVersion();
        doc.save = { kind: 'clean' };
        backend.vault().clear(doc.docKey, v);
        clearSaveTimer();
        emit();
      }
      return;
    }
    const v = backend.vault().nextVersion();
    editor.onUserEdited?.();
    if (doc.save.kind === 'conflict') {
      doc.save = { ...doc.save, editVersion: v };
    } else {
      doc.save = { kind: 'dirty', editVersion: v };
      scheduleSave();
    }
    emit();
  };

  const applyFrontmatterMarkdown = (nextMarkdown: string): Promise<ApplyFrontmatterResult> => {
    const doc = current;
    if (!alive || !doc || opening !== null) return Promise.resolve('failed');
    doc.pendingExternalLoad = null;
    const hadFrontmatter = doc.frontmatter.length > 0;
    const nextParts = splitFrontmatter(nextMarkdown);
    doc.hasBom = nextMarkdown.startsWith('\uFEFF') || doc.hasBom;
    const currentBody =
      doc.rawDraft !== null
        ? splitFrontmatter(doc.rawDraft).body
        : doc.diskBodyDocJson !== null && editor.getDocJson() === doc.diskBodyDocJson
          ? splitFrontmatter(doc.diskText).body
          : editor.serializeBody();
    let nextGap = doc.frontmatterGap;
    if (!hadFrontmatter && nextParts.frontmatter) {
      if (currentBody.length > 0 && nextParts.body.endsWith(currentBody)) {
        const prefix = nextParts.body.slice(0, nextParts.body.length - currentBody.length);
        if (/^(?:\r?\n)+$/.test(prefix)) nextGap = prefix;
      }
    } else if (!nextParts.frontmatter) {
      nextGap = '';
    }
    doc.frontmatter = nextParts.frontmatter;
    if (doc.rawDraft !== null) {
      const joined = joinFrontmatter(doc.frontmatter, `${nextGap}${currentBody}`);
      doc.rawDraft = doc.hasBom && !joined.startsWith('\uFEFF') ? `\uFEFF${joined}` : joined;
      doc.frontmatterGap = '';
    } else {
      doc.frontmatterGap = nextGap;
    }
    const v = backend.vault().nextVersion();
    editor.onUserEdited?.();
    if (doc.save.kind === 'conflict') {
      doc.save = { ...doc.save, editVersion: v };
      emit();
      return Promise.resolve('conflict');
    }
    doc.save = { kind: 'dirty', editVersion: v };
    emit();
    return flushSave().then((saved) => {
      if (saved) return 'saved';
      if (!alive || current !== doc) return 'aborted';
      if (doc.save.kind === 'conflict') return 'conflict';
      if (doc.error !== null) return 'failed';
      if (doc.save.kind === 'dirty') return 'queued';
      return 'failed';
    });
  };

  const applyTags = (tags: readonly string[]) => {
    const doc = current;
    if (!alive || !doc || opening !== null) return;
    const markdown = serializeCurrentMarkdown(doc);
    const next = updateFrontmatterTags(markdown, tags);
    if (
      next === markdown &&
      markdown === doc.diskText &&
      doc.save.kind === 'clean' &&
      !doc.inflightSave &&
      !doc.pendingWatch &&
      !doc.pendingExternalLoad &&
      !pendingExternal &&
      !composing &&
      !doc.error
    )
      return;

    return applyFrontmatterMarkdown(next);
  };

  const replaceMarkdown = async (
    nextMarkdown: string,
    expectedDoc?: LoadedDoc,
  ): Promise<boolean> => {
    const doc = current;
    if (
      !alive ||
      !doc ||
      (expectedDoc && doc !== expectedDoc) ||
      opening !== null ||
      doc.save.kind === 'conflict' ||
      doc.inflightSave !== null
    ) {
      return false;
    }
    const startEditVersion = doc.save.kind === 'clean' ? null : doc.save.editVersion;
    const startDiskText = doc.diskText;
    const unchanged = () =>
      alive &&
      current === doc &&
      doc.diskText === startDiskText &&
      (doc.save.kind === 'clean'
        ? startEditVersion === null
        : doc.save.kind === 'dirty' && doc.save.editVersion === startEditVersion);

    doc.pendingExternalLoad = null;
    const token = Symbol('replace-markdown');
    doc.pendingExternalLoad = token;
    const res = await editor.loadMarkdown(
      nextMarkdown,
      () => unchanged() && doc.pendingExternalLoad === token,
      true,
    );
    if (!unchanged() || doc.pendingExternalLoad !== token) return false;
    doc.pendingExternalLoad = null;
    if (!res.applied) return false;
    doc.frontmatter = res.frontmatter;
    doc.hasBom = nextMarkdown.startsWith('\uFEFF');
    doc.frontmatterGap = '';
    doc.rawDraft = null;
    const v = backend.vault().nextVersion();
    doc.save = { kind: 'dirty', editVersion: v };
    emit();
    await flushSave();
    return alive && current === doc && current.save.kind === 'clean';
  };

  const enterRawMarkdown = (): string => {
    const doc = current;
    if (!alive || !doc || opening !== null) return '';
    // When clean, preserve exact on-disk bytes (e.g. "* item" or trailing newlines)
    // so merely inspecting source never dirties or reformats the file.
    const initial = doc.save.kind === 'clean' ? doc.diskText : serializeCurrentMarkdown(doc);
    doc.rawDraft = initial;
    emit();
    return initial;
  };

  const setRawMarkdown = (nextMarkdown: string) => {
    const doc = current;
    if (!alive || !doc || opening !== null) return;
    doc.pendingExternalLoad = null;
    doc.rawDraft = nextMarkdown;
    doc.frontmatter = splitFrontmatter(nextMarkdown).frontmatter;
    doc.hasBom = nextMarkdown.startsWith('\uFEFF');
    doc.frontmatterGap = '';
    if (nextMarkdown === doc.diskText && !doc.inflightSave) {
      if (doc.save.kind === 'dirty') {
        backend.vault().clear(doc.docKey, doc.save.editVersion);
        doc.save = { kind: 'clean' };
        doc.error = null;
        clearSaveTimer();
        emit();
      }
      return;
    }
    const v = backend.vault().nextVersion();
    editor.onUserEdited?.();
    if (doc.save.kind === 'conflict') {
      doc.save = { ...doc.save, editVersion: v };
    } else {
      doc.save = { kind: 'dirty', editVersion: v };
      scheduleSave();
    }
    emit();
  };

  const exitRawMarkdown = async (): Promise<boolean> => {
    const doc = current;
    if (!alive || !doc || opening !== null) return false;
    if (doc.rawDraft === null) return true;
    if (doc.save.kind === 'conflict') return false;
    // Flush dirty raw source verbatim before handing ownership back to the rich editor,
    // so rapid toggling never replaces user-authored Markdown syntax with re-serialized output.
    if (doc.save.kind === 'dirty') {
      const saved = await flushSave();
      if (!alive || current !== doc || !saved || doc.rawDraft === null) return false;
    }
    const raw = doc.rawDraft;
    const isDirty = doc.save.kind !== 'clean';
    const loadToken = Symbol('exit-raw-markdown');
    doc.pendingExternalLoad = loadToken;
    const res = await editor.loadMarkdown(
      raw,
      () => alive && current === doc && doc.pendingExternalLoad === loadToken,
      isDirty,
    );
    if (!alive || current !== doc || doc.pendingExternalLoad !== loadToken || !res.applied) {
      return false;
    }
    doc.pendingExternalLoad = null;
    doc.frontmatter = res.frontmatter;
    doc.hasBom = raw.startsWith('\uFEFF');
    doc.frontmatterGap = '';
    doc.rawDraft = null;
    if (!isDirty) {
      doc.lastSavedDocJson = res.docJson;
      doc.diskBodyDocJson = res.docJson;
    } else {
      doc.diskBodyDocJson = null;
    }
    emit();
    return true;
  };

  const setComposing = (active: boolean) => {
    composing = active;
    if (!active && pendingExternal && current && pendingExternal.docToken === current.token) {
      const pending = pendingExternal;
      pendingExternal = null;
      if (pending.version !== current.version) {
        applyExternalUpdate(current, pending.text, pending.version, pending.watchSeq);
      }
    }
  };

  const setError = (message: string | null) => {
    if (!alive) return;
    if (message === null) {
      openError = null;
      if (current) current.error = null;
    } else if (current) {
      current.error = message;
    } else {
      openError = message;
    }
    emit();
  };

  const dispose = (tabKey?: string, params?: unknown) => {
    const vault = backend.vault();
    const doc = current;
    if (tabKey) {
      const rememberedTarget = opening?.target ?? doc?.target ?? null;
      if (rememberedTarget) {
        vault.setTab(tabKey, { params, target: rememberedTarget });
      }
    }
    let finalSnapshot: {
      readonly target: DocTarget;
      readonly docKey: string;
      readonly editVersion: number;
      readonly markdown: string;
      readonly baseVersion: string;
    } | null = null;
    if (doc && opening === null && doc.save.kind !== 'clean') {
      const markdown = serializeCurrentMarkdown(doc);
      vault.save(doc.docKey, {
        editVersion: doc.save.editVersion,
        markdown,
        baseVersion: doc.version,
        hasConflict: doc.save.kind === 'conflict',
        error: doc.error,
      });
      if (doc.save.kind === 'dirty') {
        finalSnapshot = {
          target: doc.target,
          docKey: doc.docKey,
          editVersion: doc.save.editVersion,
          markdown,
          baseVersion: doc.version,
        };
      }
    }
    unregisterLiveDraft();
    const inflight = doc?.inflightSave ?? null;
    const flushing = finalSnapshot && !inflight ? flushSave() : null;
    if (finalSnapshot && flushing) {
      vault.trackPendingFlush(finalSnapshot.docKey, flushing);
    }
    alive = false;
    clearSaveTimer();
    doc?.stopWatch();

    if (finalSnapshot && inflight) {
      const snap = finalSnapshot;
      const needsFollowUp =
        snap.markdown !== inflight.markdown ||
        snap.baseVersion !== inflight.expectedVersion ||
        snap.docKey !== inflight.docKey;
      const followUp = inflight.promise.then(async (prev) => {
        if (prev.kind === 'failed') return;
        if (!needsFollowUp) {
          vault.clear(snap.docKey, snap.editVersion);
          return;
        }
        try {
          const result =
            snap.target.kind === 'personal'
              ? await backend.savePersonal(snap.target.id, snap.markdown, prev.version)
              : await backend.saveWorkspace(snap.target.target, snap.markdown, prev.version);
          if (result.kind === 'saved') {
            vault.clear(snap.docKey, snap.editVersion);
          } else if (result.kind === 'conflict') {
            vault.save(snap.docKey, {
              editVersion: snap.editVersion,
              markdown: snap.markdown,
              baseVersion: prev.version,
              hasConflict: true,
              error: null,
            });
          } else {
            vault.save(snap.docKey, {
              editVersion: snap.editVersion,
              markdown: snap.markdown,
              baseVersion: prev.version,
              hasConflict: false,
              error: t('Note no longer exists on Host.'),
            });
          }
        } catch (reason) {
          const msg =
            reason instanceof Error
              ? reason.message
              : snap.target.kind === 'personal'
                ? t('Unable to save note.')
                : t('Unable to save Markdown file.');
          vault.save(snap.docKey, {
            editVersion: snap.editVersion,
            markdown: snap.markdown,
            baseVersion: prev.version,
            hasConflict: false,
            error: msg,
          });
        }
      });
      vault.trackPendingFlush(snap.docKey, followUp);
    }
  };

  return {
    get current() {
      return current;
    },
    get loading() {
      return opening !== null;
    },
    get openError() {
      return openError;
    },
    isCurrent: (doc: LoadedDoc | null): boolean => Boolean(alive && doc && current === doc),
    serializeCurrentMarkdown: (): string => (current ? serializeCurrentMarkdown(current) : ''),
    openWorkspace,
    openPersonal,
    createPersonal,
    deleteCurrentPersonal,
    handlePersonalWatchChanged,
    handlePersonalWatchMoved,
    handlePersonalWatchDeleted,
    resolveConflict,
    markEditorUpdated,
    applyFrontmatterMarkdown,
    applyTags,
    replaceMarkdown,
    enterRawMarkdown,
    setRawMarkdown,
    exitRawMarkdown,
    setComposing,
    setError,
    flushSave,
    dispose,
  };
}

export type NotesDocSession = ReturnType<typeof createNotesDocSession>;
