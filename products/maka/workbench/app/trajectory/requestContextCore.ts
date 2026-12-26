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

import type {
  AgentHistoryRequestContextInput_AgentHistoryRequestContextSection as RequestContextSection,
  AgentHistoryRequestContextInput_HistoryRowAddress as HistoryRowAddress,
  AgentHistoryRequestContextOutput_AgentHistoryRequestCompactionInfo as RequestCompactionInfo,
  AgentHistoryRequestContextOutput_AgentHistoryRequestContextFidelity as RequestContextFidelity,
  AgentHistoryRequestContextOutput_AgentHistoryRequestContextMessage as RequestContextMessage,
  AgentHistoryRequestContextOutput_AgentHistoryRequestContextParameters as RequestContextParameters,
  AgentHistoryRequestContextOutput_AgentHistoryRequestContextPart as RequestContextPart,
  AgentHistoryRequestContextOutput_AgentHistoryRequestContextTool as RequestContextTool,
  AgentHistoryRequestContextOutput_AgentHistoryRequestMediaDescriptor as RequestMediaDescriptor,
  AgentHistoryRequestContextOutput_AgentHistoryRequestSystemBlockKind as SystemBlockKind,
  AgentHistoryRequestContextOutput_AgentHistoryRequestSystemPrompt as RequestSystemPrompt,
  AgentHistoryRequestContextOutput_ModelPurpose as ModelPurpose,
  AgentHistoryRequestContextOutput_ModelUsage as ModelUsage,
  AgentHistoryRequestContextOutput_PreparedContextBreakdown as PreparedContextBreakdown,
  AgentHistoryRequestContextOutput_UsageOutcome as UsageOutcome,
} from '../../../../../packages/plugin-sdk/src/generated/methods.js';

export type {
  HistoryRowAddress,
  ModelPurpose,
  ModelUsage,
  PreparedContextBreakdown,
  RequestCompactionInfo,
  RequestContextFidelity,
  RequestContextMessage,
  RequestContextParameters,
  RequestContextPart,
  RequestContextTool,
  RequestMediaDescriptor,
  RequestSystemPrompt,
  SystemBlockKind,
  UsageOutcome,
};

export type RequestContextOverview = {
  section: 'overview';
  fidelity: RequestContextFidelity;
  stepId: string;
  attemptId: string;
  purpose: ModelPurpose;
  parameters: RequestContextParameters;
  breakdown: PreparedContextBreakdown;
  estimatedInputTokens: number;
  contextWindow?: number | null;
  inputLimit?: number | null;
  declaredWindow?: number | null;
  messageCount: number;
  toolCount: number;
  systemEstimatedTokens: number;
  systemPrompt?: RequestSystemPrompt | null;
  compaction?: RequestCompactionInfo | null;
  usage?: ModelUsage | null;
  outcome?: UsageOutcome | null;
};

export type RequestContextTab = 'overview' | 'context';
export type RequestContextViewMode = 'structured' | 'raw';
export type RequestContextSurfaceMode = 'docked' | 'expanded';

export type RequestContextLocator = {
  sessionId: string;
  through: number;
  position: HistoryRowAddress;
  attemptId: string;
};

export const DOCKED_MIN_WIDTH = 360;
export const DOCKED_MAX_WIDTH = 560;
export const DOCKED_DEFAULT_WIDTH = 420;
export const WIDE_DRAWER_MAX_WIDTH = 1160;
export const WIDE_DRAWER_PEEK_WIDTH = 48;
export const SIDE_BY_SIDE_MIN_WIDTH = 760;
export const TIMELINE_MIN_WIDTH_FOR_SIDEBAR = 560;
export const SYSTEM_BLOCK_PREVIEW_LINES = 8;
export const MESSAGE_COLLAPSE_THRESHOLD_LINES = 12;
export const MESSAGE_PREVIEW_LINES = 8;
export const THINKING_PREVIEW_LINES = 3;
export const PREFIX_COLLAPSE_MIN_MESSAGES = 12;

export function clampDockedWidth(width: number): number {
  if (!Number.isFinite(width)) return DOCKED_DEFAULT_WIDTH;
  return Math.max(DOCKED_MIN_WIDTH, Math.min(DOCKED_MAX_WIDTH, Math.round(width)));
}

export function computeWideDrawerWidth(containerWidth: number): number {
  if (!Number.isFinite(containerWidth) || containerWidth <= WIDE_DRAWER_PEEK_WIDTH) {
    return DOCKED_MIN_WIDTH;
  }
  return Math.min(
    WIDE_DRAWER_MAX_WIDTH,
    Math.max(DOCKED_MIN_WIDTH, containerWidth - WIDE_DRAWER_PEEK_WIDTH),
  );
}

export type InspectorContainerLayout =
  | { kind: 'sheet'; width: '100%'; height: '48%' | '78%' }
  | { kind: 'docked'; width: number }
  | { kind: 'expanded'; width: number; peekWidth: number };

export function computeInspectorContainerLayout(input: {
  containerWidth: number;
  terminal: boolean;
  surfaceMode: RequestContextSurfaceMode;
  dockedWidth: number;
  activeTab: RequestContextTab;
}): InspectorContainerLayout {
  if (input.terminal || input.containerWidth < SIDE_BY_SIDE_MIN_WIDTH) {
    const expandedSheet = input.surfaceMode === 'expanded' || input.activeTab === 'context';
    return { kind: 'sheet', width: '100%', height: expandedSheet ? '78%' : '48%' };
  }
  if (input.surfaceMode === 'expanded') {
    const width = computeWideDrawerWidth(input.containerWidth);
    return {
      kind: 'expanded',
      width,
      peekWidth: Math.max(0, input.containerWidth - width),
    };
  }
  return {
    kind: 'docked',
    width: clampDockedWidth(input.dockedWidth),
  };
}

/**
 * Tracks automatic left-sidebar folding when a docked inspector narrows the main
 * timeline below 560px, ensuring closing the inspector restores ONLY a fold
 * performed automatically (never overriding manual user sidebar toggles).
 */
export function createAutoSidebarController(io: {
  isExpanded(): boolean;
  setExpanded(expanded: boolean): void;
}) {
  let autoCollapsed = false;

  return {
    isAutoCollapsed(): boolean {
      return autoCollapsed;
    },
    sync(input: {
      inspectorOpen: boolean;
      docked: boolean;
      containerWidth: number;
      inspectorWidth: number;
    }): void {
      if (!input.inspectorOpen || !input.docked) {
        if (!input.inspectorOpen && autoCollapsed) {
          autoCollapsed = false;
          if (!io.isExpanded()) io.setExpanded(true);
        }
        return;
      }
      // If user manually reopened the sidebar while inspector stayed open, relinquish auto-restore ownership.
      if (autoCollapsed && io.isExpanded()) {
        autoCollapsed = false;
        return;
      }
      const remaining = input.containerWidth - input.inspectorWidth;
      if (remaining < TIMELINE_MIN_WIDTH_FOR_SIDEBAR && io.isExpanded()) {
        autoCollapsed = true;
        io.setExpanded(false);
      }
    },
    restoreIfAutoCollapsed(): void {
      if (!autoCollapsed) return;
      autoCollapsed = false;
      if (!io.isExpanded()) io.setExpanded(true);
    },
  };
}

export type CompositionSegmentKey = 'system' | 'tools' | 'history' | 'added';

export type CompositionSegment = {
  key: CompositionSegmentKey;
  tokens: number;
  share: number;
};

export type ContextCompositionSummary = {
  segments: CompositionSegment[];
  totalTokens: number;
  /** Ratio in (0, 1] marking the provider cache-read boundary along the bar, if reported. */
  cacheReadRatio: number | null;
  cacheReadTokens: number;
};

export function computeContextComposition(
  overview: Pick<
    RequestContextOverview,
    'breakdown' | 'systemEstimatedTokens' | 'estimatedInputTokens' | 'usage'
  >,
  addedEstimatedTokens?: number,
): ContextCompositionSummary {
  const systemTokens = Math.max(
    0,
    overview.systemEstimatedTokens || overview.breakdown.system.estimatedTokens || 0,
  );
  const toolsTokens = Math.max(0, overview.breakdown.toolSchemas.estimatedTokens || 0);
  const convoTokens = Math.max(
    0,
    (overview.breakdown.user.estimatedTokens || 0) +
      (overview.breakdown.assistant.estimatedTokens || 0) +
      (overview.breakdown.tool.estimatedTokens || 0),
  );
  const clampedAdded =
    addedEstimatedTokens != null && addedEstimatedTokens > 0
      ? Math.min(convoTokens, Math.round(addedEstimatedTokens))
      : 0;
  const historyTokens = Math.max(0, convoTokens - clampedAdded);

  const candidates: Array<{ key: CompositionSegmentKey; tokens: number }> = [
    { key: 'system', tokens: systemTokens },
    { key: 'tools', tokens: toolsTokens },
    { key: 'history', tokens: historyTokens },
    { key: 'added', tokens: clampedAdded },
  ];
  const raw = candidates.filter((item) => item.tokens > 0);

  const totalTokens = raw.reduce((sum, item) => sum + item.tokens, 0);
  const segments: CompositionSegment[] =
    totalTokens > 0
      ? raw.map((item) => ({
          key: item.key,
          tokens: item.tokens,
          share: item.tokens / totalTokens,
        }))
      : [];

  const usage = overview.usage;
  const cacheReadTokens = Math.max(0, usage?.cache_read_tokens ?? 0);
  const reportedInput = Math.max(0, usage?.input_tokens ?? 0);
  const denominator =
    reportedInput > 0 ? reportedInput : totalTokens || overview.estimatedInputTokens || 0;
  const cacheReadRatio =
    cacheReadTokens > 0 && denominator > 0 ? Math.min(1, cacheReadTokens / denominator) : null;

  return { segments, totalTokens, cacheReadRatio, cacheReadTokens };
}

export function estimateMessageTokens(message: RequestContextMessage): number {
  let bytes = 0;
  let mediaCount = 0;
  for (const part of message.parts) {
    switch (part.kind) {
      case 'text':
        bytes += part.totalBytes || part.text.length;
        break;
      case 'reasoning':
        bytes += part.totalBytes || part.text?.length || part.opaque?.bytes || 0;
        break;
      case 'opaque_compaction':
        bytes += part.metadata.bytes || 0;
        break;
      case 'media':
        mediaCount += 1;
        break;
      case 'tool_call':
        bytes += part.toolName.length + (part.inputTotalBytes || part.input.length);
        break;
      case 'tool_result':
        for (const out of part.parts) {
          if (out.kind === 'text') bytes += out.totalBytes || out.text.length;
          else mediaCount += 1;
        }
        break;
    }
  }
  return Math.ceil(bytes / 3) + mediaCount * 1024 + 8;
}

export function formatNonDefaultParameters(params: RequestContextParameters): string[] {
  const chips: string[] = [];
  if (params.modelId) chips.push(params.modelId);
  if (params.thinkingLevel && params.thinkingLevel !== 'off') {
    chips.push('thinking:' + params.thinkingLevel);
  }
  if (params.toolChoice && params.toolChoice !== 'auto') {
    chips.push('tool_choice:' + params.toolChoice);
  }
  if (params.toolMode && params.toolMode !== 'standard' && params.toolMode !== 'default') {
    chips.push('tools:' + params.toolMode);
  }
  if (params.maxOutputTokens != null) {
    chips.push('max_out:' + String(params.maxOutputTokens));
  }
  if (params.serviceTier && params.serviceTier !== 'default' && params.serviceTier !== 'standard') {
    chips.push('tier:' + params.serviceTier);
  }
  if (params.wireFormat) {
    chips.push(params.wireFormat);
  }
  if (params.requestCompression && params.requestCompression !== 'none') {
    chips.push('compress:' + params.requestCompression);
  }
  return chips;
}

export type ToolSchemaParamRow = {
  name: string;
  type: string;
  required: boolean;
  description: string;
  enumValues?: string[];
};

export function extractToolSchemaParams(schema: unknown): ToolSchemaParamRow[] {
  if (!schema || typeof schema !== 'object') return [];
  const obj = schema as Record<string, unknown>;
  const properties = obj.properties;
  if (!properties || typeof properties !== 'object' || Array.isArray(properties)) return [];
  const requiredSet = new Set(
    Array.isArray(obj.required)
      ? obj.required.filter((item): item is string => typeof item === 'string')
      : [],
  );
  const rows: ToolSchemaParamRow[] = [];
  for (const [name, rawSpec] of Object.entries(properties as Record<string, unknown>)) {
    const spec = rawSpec && typeof rawSpec === 'object' ? (rawSpec as Record<string, unknown>) : {};
    const type = formatJsonSchemaType(spec);
    const description = typeof spec.description === 'string' ? spec.description.trim() : '';
    const enumValues = Array.isArray(spec.enum)
      ? spec.enum.map((val) => (typeof val === 'string' ? val : JSON.stringify(val)))
      : undefined;
    rows.push({
      name,
      type,
      required: requiredSet.has(name),
      description,
      enumValues,
    });
  }
  rows.sort((a, b) => Number(b.required) - Number(a.required) || a.name.localeCompare(b.name));
  return rows;
}

function formatJsonSchemaType(spec: Record<string, unknown>): string {
  if (typeof spec.type === 'string') {
    if (spec.type === 'array' && spec.items && typeof spec.items === 'object') {
      return formatJsonSchemaType(spec.items as Record<string, unknown>) + '[]';
    }
    return spec.type;
  }
  if (Array.isArray(spec.type)) {
    return spec.type.filter((item): item is string => typeof item === 'string').join(' | ');
  }
  const union = (
    Array.isArray(spec.anyOf) ? spec.anyOf : Array.isArray(spec.oneOf) ? spec.oneOf : null
  ) as unknown[] | null;
  if (union) {
    const types = union
      .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === 'object'))
      .map((item) => formatJsonSchemaType(item))
      .filter((value) => value.length > 0);
    if (types.length > 0) return [...new Set(types)].join(' | ');
  }
  if (Array.isArray(spec.enum)) return 'enum';
  return 'any';
}

export type GroupedContextTool = {
  tool: RequestContextTool;
  displayName: string;
  namespace: string;
  called: boolean;
  params: ToolSchemaParamRow[];
};

export type ContextToolGroup = {
  namespace: string;
  isMcp: boolean;
  tools: GroupedContextTool[];
};

export function splitToolNamespace(name: string): {
  namespace: string;
  displayName: string;
  isMcp: boolean;
} {
  const mcpMatch = /^mcp__([^_]+(?:_[^_]+)*)__(.+)$/.exec(name);
  if (mcpMatch) {
    return {
      namespace: mcpMatch[1]!,
      displayName: mcpMatch[2]!,
      isMcp: true,
    };
  }
  const colonIdx = name.indexOf(':');
  if (colonIdx > 0 && colonIdx < name.length - 1) {
    return {
      namespace: name.slice(0, colonIdx),
      displayName: name.slice(colonIdx + 1),
      isMcp: false,
    };
  }
  return { namespace: '', displayName: name, isMcp: false };
}

export function groupContextTools(
  tools: readonly RequestContextTool[],
  calledToolNames: ReadonlySet<string>,
): ContextToolGroup[] {
  const byNs = new Map<string, ContextToolGroup>();
  for (const tool of tools) {
    const { namespace, displayName, isMcp } = splitToolNamespace(tool.name);
    let group = byNs.get(namespace);
    if (!group) {
      group = { namespace, isMcp, tools: [] };
      byNs.set(namespace, group);
    }
    group.tools.push({
      tool,
      displayName,
      namespace,
      called: calledToolNames.has(tool.name),
      params: extractToolSchemaParams(tool.inputSchema),
    });
  }
  const groups = [...byNs.values()];
  groups.sort((a, b) => {
    if (a.namespace === '' && b.namespace !== '') return -1;
    if (a.namespace !== '' && b.namespace === '') return 1;
    return a.namespace.localeCompare(b.namespace);
  });
  for (const group of groups) {
    group.tools.sort(
      (a, b) => Number(b.called) - Number(a.called) || a.displayName.localeCompare(b.displayName),
    );
  }
  return groups;
}

export function collectCalledToolNames(messages: readonly RequestContextMessage[]): Set<string> {
  const called = new Set<string>();
  for (const msg of messages) {
    for (const part of msg.parts) {
      if (part.kind === 'tool_call' || part.kind === 'tool_result') {
        called.add(part.toolName);
      }
    }
  }
  return called;
}

export type MessagePartition = {
  /** Index into the non-system messages array where the newly added tail begins. */
  addedStartIndex: number;
  /** Number of non-system messages that belong to the collapsible history prefix. */
  prefixCount: number;
  /** True when the prefix should be collapsed to a single hairline row by default. */
  shouldCollapsePrefix: boolean;
  /** Estimated tokens belonging to the newly added tail. */
  addedEstimatedTokens: number;
};

/**
 * Splits conversation messages (excluding System) into earlier history prefix and
 * newly added tail for this step. When total conversation messages exceed 12 and
 * a history prefix exists, the prefix defaults to collapsed while the latest
 * additions stay expanded.
 */
export function partitionContextMessages(
  messages: readonly RequestContextMessage[],
  totalCount: number,
): MessagePartition {
  const nonSystem = messages.filter((msg) => msg.role !== 'system');
  if (nonSystem.length === 0) {
    return {
      addedStartIndex: 0,
      prefixCount: 0,
      shouldCollapsePrefix: false,
      addedEstimatedTokens: 0,
    };
  }

  let addedStart = nonSystem.length - 1;
  const lastRole = nonSystem[nonSystem.length - 1]!.role;
  if (lastRole === 'user' || lastRole === 'tool') {
    while (addedStart > 0) {
      const prevRole = nonSystem[addedStart - 1]!.role;
      if (prevRole === 'user' || prevRole === 'tool') {
        addedStart -= 1;
      } else {
        break;
      }
    }
  }

  const prefixCount = addedStart;
  const shouldCollapsePrefix = totalCount > PREFIX_COLLAPSE_MIN_MESSAGES && prefixCount >= 2;
  let addedEstimatedTokens = 0;
  for (let i = addedStart; i < nonSystem.length; i += 1) {
    addedEstimatedTokens += estimateMessageTokens(nonSystem[i]!);
  }
  return {
    addedStartIndex: addedStart,
    prefixCount,
    shouldCollapsePrefix,
    addedEstimatedTokens,
  };
}

export type ToolCallLink = {
  toolCallId: string;
  shortId: string;
  toolName: string;
  callMessageIndex?: number;
  resultMessageIndex?: number;
};

export function shortToolCallId(id: string): string {
  const cleaned = id.replace(/^(call_|toolu_|fc_)/, '');
  const tail = cleaned.length > 6 ? cleaned.slice(-6) : cleaned;
  return '#' + tail;
}

export function buildToolCallLinkIndex(
  messages: readonly RequestContextMessage[],
): Map<string, ToolCallLink> {
  const map = new Map<string, ToolCallLink>();
  for (const msg of messages) {
    for (const part of msg.parts) {
      if (part.kind === 'tool_call') {
        const existing = map.get(part.toolCallId);
        if (existing) {
          existing.callMessageIndex = msg.index;
        } else {
          map.set(part.toolCallId, {
            toolCallId: part.toolCallId,
            shortId: shortToolCallId(part.toolCallId),
            toolName: part.toolName,
            callMessageIndex: msg.index,
          });
        }
      } else if (part.kind === 'tool_result') {
        const existing = map.get(part.toolCallId);
        if (existing) {
          existing.resultMessageIndex = msg.index;
        } else {
          map.set(part.toolCallId, {
            toolCallId: part.toolCallId,
            shortId: shortToolCallId(part.toolCallId),
            toolName: part.toolName,
            resultMessageIndex: msg.index,
          });
        }
      }
    }
  }
  return map;
}

export type ClampedText = {
  preview: string;
  totalLines: number;
  isClamped: boolean;
};

function visualLineColumns(line: string): number {
  let cols = 0;
  for (const ch of line) {
    cols += ch.charCodeAt(0) > 0x2e7f ? 2 : 1;
  }
  return cols;
}

function sliceVisualColumns(line: string, maxCols: number): string {
  let cols = 0;
  let out = '';
  for (const ch of line) {
    const w = ch.charCodeAt(0) > 0x2e7f ? 2 : 1;
    if (cols + w > maxCols) break;
    out += ch;
    cols += w;
  }
  return out;
}

export function clampTextLines(
  text: string,
  collapseThreshold: number,
  previewLines: number,
  wrapColumns = 72,
): ClampedText {
  const hardLines = text.split('\n');
  let totalVisualLines = 0;
  for (const line of hardLines) {
    totalVisualLines += Math.max(1, Math.ceil(visualLineColumns(line) / wrapColumns));
  }
  if (totalVisualLines <= collapseThreshold) {
    return { preview: text, totalLines: totalVisualLines, isClamped: false };
  }
  const kept: string[] = [];
  let usedLines = 0;
  for (const line of hardLines) {
    if (usedLines >= previewLines) break;
    const cols = visualLineColumns(line);
    const lineSpan = Math.max(1, Math.ceil(cols / wrapColumns));
    const remaining = previewLines - usedLines;
    if (lineSpan <= remaining) {
      kept.push(line);
      usedLines += lineSpan;
    } else {
      kept.push(sliceVisualColumns(line, remaining * wrapColumns).trimEnd() + '…');
      usedLines = previewLines;
      break;
    }
  }
  return {
    preview: kept.join('\n'),
    totalLines: totalVisualLines,
    isClamped: true,
  };
}

const DATA_URL_BASE64_RE = /^data:([^;,]+)(?:;[^;,]+)*;base64,([A-Za-z0-9+/=\s]+)$/;
const EMBEDDED_DATA_URL_BASE64_RE =
  /data:([^;,"'\s<>]+)(?:;[^;,"'\s<>]+)*;base64,([A-Za-z0-9+/=]{64,})/g;
const RAW_BASE64_RE = /^[A-Za-z0-9+/=\r\n]{512,}$/;

export function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return Math.round(bytes) + ' B';
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + ' KB';
  return (bytes / (1024 * 1024)).toFixed(1) + ' MB';
}

function estimateBase64Bytes(payload: string): number {
  const clean = payload.replace(/\s+/g, '');
  const pad = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0;
  return Math.max(0, Math.floor((clean.length * 3) / 4) - pad);
}

export function foldBase64String(value: string): string {
  const dataMatch = DATA_URL_BASE64_RE.exec(value);
  if (dataMatch) {
    const mime = dataMatch[1]!;
    return '[base64 ' + mime + ' · ' + formatByteSize(estimateBase64Bytes(dataMatch[2]!)) + ']';
  }
  if (value.length >= 512 && RAW_BASE64_RE.test(value)) {
    return '[base64 · ' + formatByteSize(estimateBase64Bytes(value)) + ']';
  }
  if (value.includes(';base64,')) {
    return value.replace(EMBEDDED_DATA_URL_BASE64_RE, (_match, mime: string, payload: string) => {
      return '[base64 ' + mime + ' · ' + formatByteSize(estimateBase64Bytes(payload)) + ']';
    });
  }
  return value;
}

export function sanitizeRawValue(value: unknown): unknown {
  if (typeof value === 'string') return foldBase64String(value);
  if (Array.isArray(value)) return value.map((item) => sanitizeRawValue(item));
  if (value && typeof value === 'object') {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      out[k] = sanitizeRawValue(v);
    }
    return out;
  }
  return value;
}

export type RawTopSectionKey = 'system' | 'tools' | 'messages' | 'options';

export function buildRawSections(
  overview: RequestContextOverview,
  messages: readonly RequestContextMessage[],
  tools: readonly RequestContextTool[] | null,
): Record<RawTopSectionKey, unknown> {
  return {
    system: sanitizeRawValue(overview.systemPrompt ?? null),
    tools: sanitizeRawValue(tools ?? { totalCount: overview.toolCount, loaded: false }),
    messages: sanitizeRawValue(messages),
    options: sanitizeRawValue({
      fidelity: overview.fidelity,
      purpose: overview.purpose,
      parameters: overview.parameters,
      breakdown: overview.breakdown,
      estimatedInputTokens: overview.estimatedInputTokens,
      contextWindow: overview.contextWindow ?? null,
      inputLimit: overview.inputLimit ?? null,
      declaredWindow: overview.declaredWindow ?? null,
      compaction: overview.compaction ?? null,
      usage: overview.usage ?? null,
      outcome: overview.outcome ?? null,
    }),
  };
}

export function formatContextAsJson(
  overview: RequestContextOverview,
  messages: readonly RequestContextMessage[],
  tools: readonly RequestContextTool[] | null,
): string {
  return JSON.stringify(buildRawSections(overview, messages, tools), null, 2);
}

export function formatContextAsPlainText(
  overview: RequestContextOverview,
  messages: readonly RequestContextMessage[],
  tools: readonly RequestContextTool[] | null,
): string {
  const lines: string[] = [];
  lines.push(
    '# Model Request Context (' + overview.parameters.modelId + ' · ' + overview.fidelity + ')',
  );
  const params = formatNonDefaultParameters(overview.parameters);
  if (params.length > 0) lines.push('Parameters: ' + params.join(' · '));
  lines.push('');

  if (overview.systemPrompt?.rendered) {
    lines.push('## System');
    lines.push(overview.systemPrompt.rendered);
    lines.push('');
  }

  if (tools && tools.length > 0) {
    lines.push('## Tools (' + String(tools.length) + ')');
    for (const tool of tools) {
      const firstLine = tool.description ? ': ' + tool.description.split('\n')[0] : '';
      lines.push('- ' + tool.name + firstLine);
    }
    lines.push('');
  } else if (overview.toolCount > 0) {
    lines.push('## Tools (' + String(overview.toolCount) + ')');
    lines.push('');
  }

  lines.push('## Messages (' + String(messages.length) + '/' + String(overview.messageCount) + ')');
  for (const msg of messages) {
    if (msg.role === 'system') continue;
    lines.push('\n[' + String(msg.index) + '] ' + msg.role.toUpperCase());
    for (const part of msg.parts) {
      switch (part.kind) {
        case 'text':
          lines.push(part.text);
          break;
        case 'reasoning':
          if (part.text) lines.push('<thinking>\n' + part.text + '\n</thinking>');
          else if (part.opaque) {
            lines.push(
              '<opaque_reasoning type=' +
                part.opaque.opaqueType +
                ' bytes=' +
                String(part.opaque.bytes) +
                ' replayable=' +
                String(part.opaque.replayable) +
                ' />',
            );
          }
          break;
        case 'opaque_compaction':
          lines.push(
            '<opaque_compaction type=' +
              part.metadata.opaqueType +
              ' bytes=' +
              String(part.metadata.bytes) +
              ' replayable=' +
              String(part.metadata.replayable) +
              ' />',
          );
          break;
        case 'media':
          lines.push('[media ' + part.media.mediaType + ' · ' + part.media.handling + ']');
          break;
        case 'tool_call':
          lines.push(
            '[tool_use ' +
              part.toolName +
              ' ' +
              shortToolCallId(part.toolCallId) +
              '] ' +
              part.input,
          );
          break;
        case 'tool_result':
          lines.push(
            '[tool_result ' +
              part.toolName +
              ' ' +
              shortToolCallId(part.toolCallId) +
              (part.isError ? ' ERROR' : '') +
              ']',
          );
          for (const out of part.parts) {
            if (out.kind === 'text') lines.push(out.text);
            else lines.push('[media ' + out.media.mediaType + ']');
          }
          break;
      }
    }
  }
  return lines.join('\n').trimEnd();
}

export type ContextOutlineItem =
  | { kind: 'section'; id: 'system' | 'tools'; label: string; meta: string }
  | { kind: 'prefix'; id: 'prefix'; count: number }
  | {
      kind: 'message';
      id: string;
      messageIndex: number;
      role: RequestContextMessage['role'];
      preview: string;
      isAdded: boolean;
    };

export function summarizeMessagePreview(message: RequestContextMessage): string {
  for (const part of message.parts) {
    if (part.kind === 'text' && part.text.trim()) {
      return part.text.replace(/\s+/g, ' ').trim().slice(0, 64);
    }
    if (part.kind === 'tool_call') {
      return part.toolName + ' ' + shortToolCallId(part.toolCallId);
    }
    if (part.kind === 'tool_result') {
      return part.toolName + ' ' + shortToolCallId(part.toolCallId);
    }
    if (part.kind === 'reasoning') {
      if (part.text?.trim()) return part.text.replace(/\s+/g, ' ').trim().slice(0, 56);
      if (part.opaque) return part.opaque.opaqueType;
    }
    if (part.kind === 'media') {
      return part.media.mediaType;
    }
    if (part.kind === 'opaque_compaction') {
      return part.metadata.opaqueType;
    }
  }
  return message.role;
}

export function buildContextOutline(
  overview: RequestContextOverview,
  messages: readonly RequestContextMessage[],
  partition: MessagePartition,
  prefixExpanded: boolean,
): ContextOutlineItem[] {
  const items: ContextOutlineItem[] = [];
  if (overview.systemPrompt || overview.systemEstimatedTokens > 0) {
    items.push({
      kind: 'section',
      id: 'system',
      label: 'System',
      meta: String(overview.systemPrompt?.blocks.length ?? 0),
    });
  }
  if (overview.toolCount > 0) {
    items.push({
      kind: 'section',
      id: 'tools',
      label: 'Tools',
      meta: String(overview.toolCount),
    });
  }
  const nonSystem = messages.filter((msg) => msg.role !== 'system');
  if (partition.shouldCollapsePrefix && !prefixExpanded) {
    items.push({ kind: 'prefix', id: 'prefix', count: partition.prefixCount });
    for (let i = partition.addedStartIndex; i < nonSystem.length; i += 1) {
      const msg = nonSystem[i]!;
      items.push({
        kind: 'message',
        id: 'msg-' + String(msg.index),
        messageIndex: msg.index,
        role: msg.role,
        preview: summarizeMessagePreview(msg),
        isAdded: true,
      });
    }
  } else {
    for (let i = 0; i < nonSystem.length; i += 1) {
      const msg = nonSystem[i]!;
      items.push({
        kind: 'message',
        id: 'msg-' + String(msg.index),
        messageIndex: msg.index,
        role: msg.role,
        preview: summarizeMessagePreview(msg),
        isAdded: i >= partition.addedStartIndex,
      });
    }
  }
  return items;
}

export type RequestContextQueryResponse =
  | RequestContextOverview
  | {
      section: 'messages';
      fidelity: RequestContextFidelity;
      totalCount: number;
      messages: RequestContextMessage[];
      nextCursor?: string | null;
    }
  | {
      section: 'tools';
      fidelity: RequestContextFidelity;
      totalCount: number;
      toolCatalogDigest: string;
      tools: RequestContextTool[];
      nextCursor?: string | null;
    };

export type RequestContextReader = (input: {
  sessionId: string;
  through: number;
  position: RequestContextLocator['position'];
  attemptId: string;
  section: RequestContextSection;
  cursor?: string | null;
}) => Promise<RequestContextQueryResponse>;

export type RequestContextExportSnapshot = {
  overview: RequestContextOverview;
  messages: RequestContextMessage[];
  tools: RequestContextTool[] | null;
};

type CachedRequestContext = {
  overview: RequestContextOverview;
  messagesFidelity: RequestContextFidelity;
  messages: RequestContextMessage[];
  messagesTotalCount: number;
  messagesNextCursor: string | null;
  tools: RequestContextTool[] | null;
  toolsTotalCount: number;
  toolsNextCursor: string | null;
};

type FailedRequestContextOp =
  | { kind: 'initial' }
  | { kind: 'messages-page' }
  | { kind: 'messages-reload' }
  | { kind: 'tools-initial' }
  | { kind: 'tools-page' };

type PageOutcome =
  | { status: 'ok'; nextCursor: string | null; restarted?: boolean }
  | { status: 'aborted' }
  | { status: 'failed'; message: string };

const DEFAULT_MAX_CACHE_ENTRIES = 16;

export function locatorKey(locator: RequestContextLocator | null | undefined): string | null {
  if (!locator) return null;
  return JSON.stringify([locator.sessionId, locator.through, locator.attemptId]);
}

export function createRequestContextController(props: {
  read: RequestContextReader;
  maxEntries?: number;
  onChange?: () => void;
}) {
  const maxEntries = Math.max(1, props.maxEntries ?? DEFAULT_MAX_CACHE_ENTRIES);
  const cache = new Map<string, CachedRequestContext>();
  let currentActive = false;
  let currentLocator: RequestContextLocator | null = null;
  let currentKey: string | null = null;
  let loading = false;
  let loadingMoreMessages = false;
  let loadingTools = false;
  let error: string | null = null;
  let failedOp: FailedRequestContextOp | null = null;
  let activeGeneration = 0;
  let alive = true;
  let inFlightMessages: { gen: number; token: object; promise: Promise<PageOutcome> } | null = null;
  let inFlightTools: { gen: number; token: object; promise: Promise<PageOutcome> } | null = null;

  const notify = () => {
    props.onChange?.();
  };

  const touchCache = (key: string, entry: CachedRequestContext) => {
    cache.delete(key);
    cache.set(key, entry);
    while (cache.size > maxEntries) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined) break;
      cache.delete(oldest);
    }
    notify();
  };

  const loadInitial = async (
    locator: RequestContextLocator,
    key: string,
    force: boolean,
    gen: number,
  ) => {
    loading = true;
    error = null;
    failedOp = null;
    notify();
    try {
      const [overviewRes, messagesRes] = await Promise.all([
        props.read({ ...locator, section: 'overview' }),
        props.read({ ...locator, section: 'messages' }),
      ]);
      if (!alive || gen !== activeGeneration) return;
      if (overviewRes.section !== 'overview' || messagesRes.section !== 'messages') {
        throw new Error('Unexpected historyRequestContext response');
      }
      let effectiveOverview = overviewRes;
      let effectiveMessages = messagesRes;
      if (overviewRes.fidelity === 'exact' && messagesRes.fidelity === 'reconstructed') {
        effectiveOverview = { ...overviewRes, fidelity: 'reconstructed' };
      } else if (overviewRes.fidelity === 'reconstructed' && messagesRes.fidelity === 'exact') {
        // GC landed between the two parallel reads; reload messages page 1 so the whole buffer matches.
        const refreshed = await props.read({ ...locator, section: 'messages' });
        if (!alive || gen !== activeGeneration) return;
        if (refreshed.section !== 'messages') {
          throw new Error('Unexpected historyRequestContext response');
        }
        effectiveMessages = refreshed;
        if (refreshed.fidelity === 'reconstructed') {
          effectiveOverview = { ...overviewRes, fidelity: 'reconstructed' };
        }
      }
      const existing = cache.get(key);
      touchCache(key, {
        overview: effectiveOverview,
        messagesFidelity: effectiveMessages.fidelity,
        messages: effectiveMessages.messages,
        messagesTotalCount: effectiveMessages.totalCount,
        messagesNextCursor: effectiveMessages.nextCursor ?? null,
        tools: force ? null : (existing?.tools ?? null),
        toolsTotalCount: force
          ? effectiveOverview.toolCount
          : (existing?.toolsTotalCount ?? effectiveOverview.toolCount),
        toolsNextCursor: force ? null : (existing?.toolsNextCursor ?? null),
      });
    } catch (reason) {
      if (!alive || gen !== activeGeneration) return;
      error = reason instanceof Error ? reason.message : String(reason);
      failedOp = { kind: 'initial' };
      notify();
    } finally {
      if (alive && gen === activeGeneration) {
        loading = false;
        notify();
      }
    }
  };

  const syncTarget = (active: boolean, locator: RequestContextLocator | null) => {
    if (!alive) return;
    const nextLocator = active ? locator : null;
    const nextKey = active ? locatorKey(locator) : null;
    if (active === currentActive && nextKey === currentKey) {
      currentLocator = nextLocator;
      return;
    }
    currentActive = active;
    currentLocator = nextLocator;
    currentKey = nextKey;
    activeGeneration += 1;
    loading = false;
    loadingMoreMessages = false;
    loadingTools = false;
    inFlightMessages = null;
    inFlightTools = null;
    error = null;
    failedOp = null;
    if (!active || !nextLocator || !nextKey) {
      notify();
      return;
    }
    const hit = cache.get(nextKey);
    if (hit) {
      cache.delete(nextKey);
      cache.set(nextKey, hit);
      notify();
      return;
    }
    void loadInitial(nextLocator, nextKey, false, activeGeneration);
  };

  const reloadMessagesFromStart = async () => {
    if (!alive || !currentActive || !currentLocator || !currentKey) return;
    if (loadingMoreMessages) return;
    const locator = currentLocator;
    const key = currentKey;
    const gen = activeGeneration;
    loadingMoreMessages = true;
    error = null;
    failedOp = null;
    notify();
    try {
      const fresh = await props.read({ ...locator, section: 'messages' });
      if (!alive || gen !== activeGeneration) return;
      if (fresh.section !== 'messages') {
        throw new Error('Unexpected historyRequestContext response');
      }
      const latest = cache.get(key);
      if (!latest) return;
      const nextOverview =
        fresh.fidelity === 'reconstructed' && latest.overview.fidelity === 'exact'
          ? { ...latest.overview, fidelity: 'reconstructed' as const }
          : latest.overview;
      touchCache(key, {
        ...latest,
        overview: nextOverview,
        messagesFidelity: fresh.fidelity,
        messages: fresh.messages,
        messagesTotalCount: fresh.totalCount,
        messagesNextCursor: fresh.nextCursor ?? null,
      });
    } catch (reason) {
      if (alive && gen === activeGeneration) {
        error = reason instanceof Error ? reason.message : String(reason);
        failedOp = { kind: 'messages-reload' };
        notify();
      }
    } finally {
      if (alive && gen === activeGeneration) {
        loadingMoreMessages = false;
        notify();
      }
    }
  };

  const loadMessagesPageInternal = async (
    locator: RequestContextLocator,
    key: string,
    gen: number,
    cursor: string,
  ): Promise<PageOutcome> => {
    if (!alive || gen !== activeGeneration || currentKey !== key) {
      return { status: 'aborted' };
    }
    if (inFlightMessages && inFlightMessages.gen === gen) {
      return inFlightMessages.promise;
    }
    const token = {};
    let restartingAfterDegradation = false;
    const run = (async (): Promise<PageOutcome> => {
      loadingMoreMessages = true;
      error = null;
      failedOp = null;
      notify();
      try {
        const res = await props.read({
          ...locator,
          section: 'messages',
          cursor,
        });
        if (!alive || gen !== activeGeneration || currentKey !== key) {
          return { status: 'aborted' };
        }
        if (res.section !== 'messages') {
          throw new Error('Unexpected historyRequestContext response');
        }
        const latest = cache.get(key);
        if (!latest) return { status: 'aborted' };
        if (latest.messagesFidelity === 'exact' && res.fidelity === 'reconstructed') {
          // Ephemeral chunks were GC'd mid-pagination; never splice reconstructed pages onto exact pages.
          restartingAfterDegradation = true;
          if (latest.overview.fidelity !== 'reconstructed') {
            touchCache(key, {
              ...latest,
              overview: { ...latest.overview, fidelity: 'reconstructed' },
            });
          }
          const fresh = await props.read({ ...locator, section: 'messages' });
          if (!alive || gen !== activeGeneration || currentKey !== key) {
            return { status: 'aborted' };
          }
          if (fresh.section !== 'messages') {
            throw new Error('Unexpected historyRequestContext response');
          }
          const after = cache.get(key);
          if (!after) return { status: 'aborted' };
          const freshNextCursor = fresh.nextCursor ?? null;
          touchCache(key, {
            ...after,
            overview: { ...after.overview, fidelity: 'reconstructed' },
            messagesFidelity: fresh.fidelity,
            messages: fresh.messages,
            messagesTotalCount: fresh.totalCount,
            messagesNextCursor: freshNextCursor,
          });
          return { status: 'ok', nextCursor: freshNextCursor, restarted: true };
        }
        const rawNextCursor = res.nextCursor ?? null;
        if (rawNextCursor === cursor) {
          throw new Error('Messages pagination cursor did not advance');
        }
        const seen = new Set(latest.messages.map((msg) => msg.index));
        const merged = [...latest.messages];
        for (const msg of res.messages) {
          if (!seen.has(msg.index)) merged.push(msg);
        }
        const nextOverview =
          res.fidelity === 'reconstructed' && latest.overview.fidelity === 'exact'
            ? { ...latest.overview, fidelity: 'reconstructed' as const }
            : latest.overview;
        touchCache(key, {
          ...latest,
          overview: nextOverview,
          messagesFidelity: res.fidelity,
          messages: merged,
          messagesTotalCount: res.totalCount,
          messagesNextCursor: rawNextCursor,
        });
        return { status: 'ok', nextCursor: rawNextCursor };
      } catch (reason) {
        if (!alive || gen !== activeGeneration || currentKey !== key) {
          return { status: 'aborted' };
        }
        const message = reason instanceof Error ? reason.message : String(reason);
        error = message;
        failedOp = restartingAfterDegradation
          ? { kind: 'messages-reload' }
          : { kind: 'messages-page' };
        notify();
        return { status: 'failed', message };
      } finally {
        if (inFlightMessages?.token === token) {
          inFlightMessages = null;
        }
        if (alive && gen === activeGeneration) {
          loadingMoreMessages = false;
          notify();
        }
      }
    })();
    inFlightMessages = { gen, token, promise: run };
    return run;
  };

  const loadMoreMessages = async () => {
    if (!alive || !currentActive || !currentLocator || !currentKey) return;
    const entry = cache.get(currentKey);
    if (!entry || !entry.messagesNextCursor || loadingMoreMessages) return;
    await loadMessagesPageInternal(
      currentLocator,
      currentKey,
      activeGeneration,
      entry.messagesNextCursor,
    );
  };

  const loadToolsPageInternal = async (
    locator: RequestContextLocator,
    key: string,
    gen: number,
    cursor: string | null,
  ): Promise<PageOutcome> => {
    if (!alive || gen !== activeGeneration || currentKey !== key) {
      return { status: 'aborted' };
    }
    if (inFlightTools && inFlightTools.gen === gen) {
      return inFlightTools.promise;
    }
    const token = {};
    const run = (async (): Promise<PageOutcome> => {
      loadingTools = true;
      error = null;
      failedOp = null;
      notify();
      try {
        const res = await props.read({
          ...locator,
          section: 'tools',
          cursor: cursor ?? undefined,
        });
        if (!alive || gen !== activeGeneration || currentKey !== key) {
          return { status: 'aborted' };
        }
        if (res.section !== 'tools') {
          throw new Error('Unexpected historyRequestContext response');
        }
        const latest = cache.get(key);
        if (!latest) return { status: 'aborted' };
        const prev = cursor ? (latest.tools ?? []) : [];
        const seen = new Set(prev.map((tool) => tool.name));
        const merged = [...prev];
        for (const tool of res.tools) {
          if (!seen.has(tool.name)) merged.push(tool);
        }
        const nextOverview =
          res.fidelity === 'reconstructed' && latest.overview.fidelity === 'exact'
            ? { ...latest.overview, fidelity: 'reconstructed' as const }
            : latest.overview;
        const rawNextCursor = res.nextCursor ?? null;
        if (cursor !== null && rawNextCursor === cursor) {
          throw new Error('Tools pagination cursor did not advance');
        }
        touchCache(key, {
          ...latest,
          overview: nextOverview,
          tools: merged,
          toolsTotalCount: res.totalCount,
          toolsNextCursor: rawNextCursor,
        });
        return { status: 'ok', nextCursor: rawNextCursor };
      } catch (reason) {
        if (!alive || gen !== activeGeneration || currentKey !== key) {
          return { status: 'aborted' };
        }
        const message = reason instanceof Error ? reason.message : String(reason);
        error = message;
        failedOp = cursor ? { kind: 'tools-page' } : { kind: 'tools-initial' };
        notify();
        return { status: 'failed', message };
      } finally {
        if (inFlightTools?.token === token) {
          inFlightTools = null;
        }
        if (alive && gen === activeGeneration) {
          loadingTools = false;
          notify();
        }
      }
    })();
    inFlightTools = { gen, token, promise: run };
    return run;
  };

  const ensureToolsLoaded = async () => {
    if (!alive || !currentActive || !currentLocator || !currentKey) return;
    if (failedOp?.kind === 'tools-initial' || failedOp?.kind === 'tools-page') return;
    const entry = cache.get(currentKey);
    if (!entry || entry.tools !== null || entry.overview.toolCount === 0) return;
    await loadToolsPageInternal(currentLocator, currentKey, activeGeneration, null);
  };

  const loadMoreTools = async () => {
    if (!alive || !currentActive || !currentLocator || !currentKey) return;
    const entry = cache.get(currentKey);
    if (!entry || !entry.toolsNextCursor) return;
    await loadToolsPageInternal(
      currentLocator,
      currentKey,
      activeGeneration,
      entry.toolsNextCursor,
    );
  };

  const prepareExportSnapshot = async (): Promise<RequestContextExportSnapshot | null> => {
    if (!alive || !currentActive || !currentLocator || !currentKey) return null;
    const targetLocator = currentLocator;
    const targetKey = currentKey;
    const targetGen = activeGeneration;
    if (!cache.has(targetKey)) return null;

    const seenToolCursors = new Set<string>();
    while (alive && activeGeneration === targetGen && currentKey === targetKey) {
      const entry = cache.get(targetKey);
      if (!entry) return null;
      let cursor: string | null;
      if (entry.tools === null && entry.overview.toolCount > 0) {
        cursor = null;
      } else if (entry.toolsNextCursor) {
        cursor = entry.toolsNextCursor;
      } else {
        break;
      }
      if (cursor !== null) {
        if (seenToolCursors.has(cursor)) {
          throw new Error('Tools pagination cursor did not advance');
        }
        seenToolCursors.add(cursor);
      }
      const outcome = await loadToolsPageInternal(targetLocator, targetKey, targetGen, cursor);
      if (outcome.status === 'aborted') return null;
      if (outcome.status === 'failed') {
        throw new Error(outcome.message);
      }
    }

    const seenMessageCursors = new Set<string>();
    let degradationRestarts = 0;
    while (alive && activeGeneration === targetGen && currentKey === targetKey) {
      const entry = cache.get(targetKey);
      if (!entry) return null;
      const cursor = entry.messagesNextCursor;
      if (!cursor) break;
      if (seenMessageCursors.has(cursor)) {
        throw new Error('Messages pagination cursor did not advance');
      }
      seenMessageCursors.add(cursor);
      const outcome = await loadMessagesPageInternal(targetLocator, targetKey, targetGen, cursor);
      if (outcome.status === 'aborted') return null;
      if (outcome.status === 'failed') {
        throw new Error(outcome.message);
      }
      if (outcome.restarted) {
        if (degradationRestarts >= 1) {
          throw new Error('Messages pagination restarted repeatedly');
        }
        degradationRestarts += 1;
        seenMessageCursors.clear();
      }
    }

    if (!alive || activeGeneration !== targetGen || currentKey !== targetKey) {
      return null;
    }
    const finalEntry = cache.get(targetKey);
    if (!finalEntry) return null;
    return {
      overview: finalEntry.overview,
      messages: [...finalEntry.messages],
      tools: finalEntry.tools ? [...finalEntry.tools] : null,
    };
  };

  const ensureAllToolsForExport = async () => {
    await prepareExportSnapshot();
  };

  const retry = () => {
    if (!alive || !currentActive || !currentLocator || !currentKey) return;
    const entry = cache.get(currentKey);
    if (failedOp?.kind === 'messages-page' && entry?.messagesNextCursor) {
      void loadMoreMessages();
      return;
    }
    if (failedOp?.kind === 'messages-reload' && entry) {
      void reloadMessagesFromStart();
      return;
    }
    if (failedOp?.kind === 'tools-initial' && entry && entry.tools === null) {
      void loadToolsPageInternal(currentLocator, currentKey, activeGeneration, null);
      return;
    }
    if (failedOp?.kind === 'tools-page' && entry?.toolsNextCursor) {
      void loadToolsPageInternal(
        currentLocator,
        currentKey,
        activeGeneration,
        entry.toolsNextCursor,
      );
      return;
    }
    activeGeneration += 1;
    loadingMoreMessages = false;
    loadingTools = false;
    inFlightMessages = null;
    inFlightTools = null;
    void loadInitial(currentLocator, currentKey, true, activeGeneration);
  };

  const dispose = () => {
    alive = false;
    activeGeneration += 1;
    inFlightMessages = null;
    inFlightTools = null;
  };

  const currentEntry = () => (currentKey ? (cache.get(currentKey) ?? null) : null);

  return {
    syncTarget,
    dispose,
    currentKey: () => currentKey,
    loading: () => loading,
    loadingMoreMessages: () => loadingMoreMessages,
    loadingTools: () => loadingTools,
    error: () => error,
    overview: () => currentEntry()?.overview ?? null,
    cachedOverviewFor: (locator: RequestContextLocator | null | undefined) => {
      const key = locatorKey(locator);
      return key ? (cache.get(key)?.overview ?? null) : null;
    },
    messages: () => currentEntry()?.messages ?? [],
    messagesTotalCount: () =>
      currentEntry()?.messagesTotalCount ?? currentEntry()?.overview.messageCount ?? 0,
    messagesNextCursor: () => currentEntry()?.messagesNextCursor ?? null,
    tools: () => currentEntry()?.tools ?? null,
    toolsTotalCount: () =>
      currentEntry()?.toolsTotalCount ?? currentEntry()?.overview.toolCount ?? 0,
    toolsNextCursor: () => currentEntry()?.toolsNextCursor ?? null,
    cacheKeys: () => Array.from(cache.keys()),
    retry,
    loadMoreMessages,
    ensureToolsLoaded,
    loadMoreTools,
    ensureAllToolsForExport,
    prepareExportSnapshot,
  };
}
