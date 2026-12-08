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

export const PROMPT_TEMPLATES_STORAGE_KEY = 'maka.composer.prompt-templates';
export const PROMPT_TEMPLATE_NAME_MAX_LENGTH = 48;

export const BUILTIN_SLASH_TRIGGERS: ReadonlySet<string> = new Set([
  'resume',
  'find',
  'new',
  'bot',
  'workspace',
  'model',
  'settings',
  'files',
  'goal',
  'compact',
  'latest',
  'history',
  'activity',
  'stop',
  'reset-scale',
  'skill',
]);

export interface PromptTemplate {
  readonly id: string;
  readonly name: string;
  readonly title: string;
  readonly content: string;
  readonly updatedAt: number;
}

export interface PromptTemplateInput {
  readonly name: string;
  readonly title?: string;
  readonly content: string;
}

export type PromptTemplateNameIssue = 'empty' | 'invalid' | 'duplicate';

export interface PromptTemplateValidation {
  readonly name: string;
  readonly nameIssue: PromptTemplateNameIssue | null;
  readonly conflictsWithCommand: boolean;
  readonly contentEmpty: boolean;
  readonly valid: boolean;
}

const SLUG_PATTERN = /^[a-z0-9][a-z0-9._-]*$/;

export function normalizePromptTemplateName(raw: string): string {
  return raw.trim().replace(/^\/+/, '').toLowerCase();
}

export function isValidPromptTemplateName(name: string): boolean {
  return name.length <= PROMPT_TEMPLATE_NAME_MAX_LENGTH && SLUG_PATTERN.test(name);
}

export function conflictsWithBuiltinSlashCommand(name: string): boolean {
  return BUILTIN_SLASH_TRIGGERS.has(normalizePromptTemplateName(name));
}

export function validatePromptTemplateDraft(
  input: PromptTemplateInput,
  existing: readonly PromptTemplate[],
  editingId?: string | null,
): PromptTemplateValidation {
  const name = normalizePromptTemplateName(input.name);
  let nameIssue: PromptTemplateNameIssue | null = null;
  if (!name) {
    nameIssue = 'empty';
  } else if (!isValidPromptTemplateName(name)) {
    nameIssue = 'invalid';
  } else if (existing.some((item) => item.id !== editingId && item.name === name)) {
    nameIssue = 'duplicate';
  }
  const contentEmpty = input.content.trim().length === 0;
  return {
    name,
    nameIssue,
    conflictsWithCommand: nameIssue === null && conflictsWithBuiltinSlashCommand(name),
    contentEmpty,
    valid: nameIssue === null && !contentEmpty,
  };
}

export function promptTemplateDisplayTitle(
  template: Pick<PromptTemplate, 'name' | 'title'>,
): string {
  const trimmed = template.title.trim();
  return trimmed || template.name;
}

export function promptTemplatePreview(content: string): string {
  return content.replace(/\s+/gu, ' ').trim();
}

export function promptTemplateDetail(
  template: Pick<PromptTemplate, 'name' | 'title' | 'content'>,
): string {
  const preview = promptTemplatePreview(template.content);
  const title = template.title.trim();
  if (!title || title.toLowerCase() === template.name.toLowerCase()) return preview;
  return preview ? `${title} · ${preview}` : title;
}

function sanitizeTemplate(entry: unknown): PromptTemplate | null {
  if (!entry || typeof entry !== 'object') return null;
  const record = entry as Record<string, unknown>;
  if (typeof record.id !== 'string' || !record.id.trim()) return null;
  if (typeof record.name !== 'string') return null;
  const name = normalizePromptTemplateName(record.name);
  if (!isValidPromptTemplateName(name)) return null;
  if (typeof record.content !== 'string' || !record.content.trim()) return null;
  const title = typeof record.title === 'string' ? record.title.trim() : '';
  const updatedAt =
    typeof record.updatedAt === 'number' &&
    Number.isFinite(record.updatedAt) &&
    record.updatedAt >= 0
      ? Math.floor(record.updatedAt)
      : 0;
  return {
    id: record.id.trim(),
    name,
    title,
    content: record.content,
    updatedAt,
  };
}

function sortByName(templates: readonly PromptTemplate[]): PromptTemplate[] {
  return [...templates].sort((a, b) => a.name.localeCompare(b.name));
}

export function parsePromptTemplates(raw: string | null | undefined): PromptTemplate[] {
  if (!raw || typeof raw !== 'string') return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return [];
  }
  const list = Array.isArray(parsed)
    ? parsed
    : parsed &&
        typeof parsed === 'object' &&
        Array.isArray((parsed as Record<string, unknown>).templates)
      ? ((parsed as Record<string, unknown>).templates as unknown[])
      : null;
  if (!list) return [];

  const byId = new Map<string, PromptTemplate>();
  for (const item of list) {
    const clean = sanitizeTemplate(item);
    if (!clean) continue;
    const prev = byId.get(clean.id);
    if (!prev || clean.updatedAt > prev.updatedAt) {
      byId.set(clean.id, clean);
    }
  }

  const byName = new Map<string, PromptTemplate>();
  for (const clean of byId.values()) {
    const prev = byName.get(clean.name);
    if (!prev || clean.updatedAt > prev.updatedAt) {
      byName.set(clean.name, clean);
    }
  }
  return sortByName([...byName.values()]);
}

export function serializePromptTemplates(templates: readonly PromptTemplate[]): string {
  return JSON.stringify({
    version: 1,
    templates: sortByName(templates),
  });
}

function matchRank(template: PromptTemplate, query: string): number {
  const name = template.name.toLowerCase();
  if (name === query) return 0;
  if (name.startsWith(query)) return 1;
  const title = template.title.trim().toLowerCase();
  if (title && title.startsWith(query)) return 2;
  if (name.includes(query)) return 3;
  if (title && title.includes(query)) return 4;
  if (template.content.toLowerCase().includes(query)) return 5;
  return -1;
}

export function matchPromptTemplates(
  templates: readonly PromptTemplate[],
  rawQuery: string,
): PromptTemplate[] {
  const query = rawQuery.trim().replace(/^\/+/, '').toLowerCase();
  if (!query) return sortByName(templates);
  const scored: { template: PromptTemplate; rank: number }[] = [];
  for (const template of templates) {
    const rank = matchRank(template, query);
    if (rank >= 0) scored.push({ template, rank });
  }
  scored.sort(
    (a, b) =>
      a.rank - b.rank ||
      b.template.updatedAt - a.template.updatedAt ||
      a.template.name.localeCompare(b.template.name),
  );
  return scored.map((entry) => entry.template);
}

function defaultTemplateId(now: number, existing: readonly PromptTemplate[]): string {
  const used = new Set(existing.map((item) => item.id));
  for (let attempt = 0; attempt < 32; attempt += 1) {
    const candidate = `pt_${now.toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
    if (!used.has(candidate)) return candidate;
  }
  let suffix = existing.length + 1;
  while (used.has(`pt_${now.toString(36)}_${suffix}`)) suffix += 1;
  return `pt_${now.toString(36)}_${suffix}`;
}

export function upsertPromptTemplate(
  existing: readonly PromptTemplate[],
  input: PromptTemplateInput,
  options: { id?: string | null; now?: number; createId?: () => string } = {},
): { templates: PromptTemplate[]; saved: PromptTemplate } {
  const editingId = options.id ?? null;
  const validation = validatePromptTemplateDraft(input, existing, editingId);
  if (!validation.valid) {
    throw new Error(
      validation.nameIssue === 'duplicate'
        ? `Duplicate prompt template name: ${validation.name}`
        : validation.nameIssue === 'empty'
          ? 'Prompt template name is required.'
          : validation.nameIssue === 'invalid'
            ? `Invalid prompt template name: ${validation.name}`
            : 'Prompt template content is required.',
    );
  }
  const now = options.now ?? Date.now();
  const id = editingId ?? options.createId?.() ?? defaultTemplateId(now, existing);
  const saved: PromptTemplate = {
    id,
    name: validation.name,
    title: (input.title ?? '').trim(),
    content: input.content,
    updatedAt: now,
  };
  const rest = existing.filter((item) => item.id !== id);
  return {
    templates: sortByName([...rest, saved]),
    saved,
  };
}

export function deletePromptTemplate(
  existing: readonly PromptTemplate[],
  id: string,
): PromptTemplate[] {
  return existing.filter((item) => item.id !== id);
}

function isUtf16Boundary(text: string, offset: number): boolean {
  return (
    Number.isInteger(offset) &&
    offset >= 0 &&
    offset <= text.length &&
    !(
      offset > 0 &&
      offset < text.length &&
      text.charCodeAt(offset - 1) >= 0xd800 &&
      text.charCodeAt(offset - 1) <= 0xdbff &&
      text.charCodeAt(offset) >= 0xdc00 &&
      text.charCodeAt(offset) <= 0xdfff
    )
  );
}

function isValidUtf16Range(text: string, range: { start: number; end: number }): boolean {
  return (
    range.start <= range.end &&
    isUtf16Boundary(text, range.start) &&
    isUtf16Boundary(text, range.end)
  );
}

export function promptTemplateEdit(
  text: string,
  selection: { start: number; end: number },
  token: { start: number; end: number } | null,
  content: string,
): { start: number; end: number; text: string } {
  const range = token ?? selection;
  if (!isValidUtf16Range(text, selection) || !isValidUtf16Range(text, range)) {
    throw new RangeError('Invalid UTF-16 completion range.');
  }
  return {
    start: range.start,
    end: range.end,
    text: content,
  };
}
