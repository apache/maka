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

import { displayText, tr, type MessageKey } from './locale';
import { record, type ToolProjection, type ToolSection } from './toolCards';
import type { ActivityPresentation } from './toolActivityPresentation';

function section(label: MessageKey, value: unknown, style?: ToolSection['style']): ToolSection[] {
  return typeof value === 'string' && value.trim()
    ? [{ label: tr(label), text: value, style }]
    : [];
}

const processStates = {
  starting: 'Preparing at capture',
  running: 'Running at capture',
  completed: 'Completed',
  failed: 'Failed',
  timed_out: 'Timed out',
  cancelled: 'Stopped',
  orphaned: 'Outcome unknown',
} as const;

function healthResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  const process = record(result?.process);
  const endpoint = record(result?.endpoint);
  if (
    !process ||
    !endpoint ||
    typeof process.status !== 'string' ||
    !Object.hasOwn(processStates, process.status)
  )
    return null;
  const status = process.status as keyof typeof processStates;
  const exit = typeof process.exitCode === 'number' ? process.exitCode : null;
  const failed = status === 'failed' || status === 'timed_out' || (exit !== null && exit !== 0);
  const sections: ToolSection[] = [
    {
      label: tr('Background process'),
      text: [
        tr(processStates[status]),
        exit === null ? '' : tr('Exit {code}', { code: String(exit) }),
      ]
        .filter(Boolean)
        .join(' · '),
      tone: failed ? 'error' : status === 'orphaned' ? 'warning' : undefined,
    },
  ];
  sections.push(...section('Error', process.failureMessage));
  const url = typeof endpoint.target === 'string' ? endpoint.target : '';
  if (endpoint.state === 'checked') {
    const status =
      endpoint.health === 'healthy'
        ? tr('Endpoint reachable')
        : endpoint.health === 'unhealthy'
          ? tr('Endpoint unhealthy')
          : tr('Endpoint health unknown');
    const code = typeof endpoint.httpStatus === 'number' ? `HTTP ${endpoint.httpStatus}` : '';
    sections.push({
      label: tr('Endpoint'),
      text: [status, code, url].filter(Boolean).join(' · '),
      tone: endpoint.health === 'healthy' ? undefined : 'warning',
    });
  } else if (endpoint.state === 'unknown') {
    sections.push({
      label: tr('Endpoint'),
      text: [tr('Endpoint health unknown'), url, endpoint.error]
        .filter((item) => typeof item === 'string' && item)
        .join('\n'),
      tone: 'warning',
    });
  }
  const logs = record(process.logs);
  sections.push(...section('Process output', logs?.stdout ?? logs?.scrollback, 'code'));
  sections.push(...section('Process errors', logs?.stderr, 'code'));
  return sections;
}

function skillMatches(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (!Array.isArray(result?.matches)) return null;
  const matches = result.matches.flatMap((item: unknown) => {
    const skill = record(item);
    if (typeof skill?.name !== 'string') return [];
    return [
      typeof skill.description === 'string' && skill.description
        ? `${skill.name}
${skill.description}`
        : skill.name,
    ];
  });
  if (matches.length === 0) return [{ label: tr('Skills'), text: tr('No matching skills') }];
  return [
    { label: tr('Matching skills'), text: matches.join('\n\n') },
    ...(result.truncated === true && typeof result.matchedCount === 'number'
      ? [
          {
            label: tr('Results'),
            text: tr('{shown} of {total} matching skills', {
              shown: matches.length,
              total: result.matchedCount,
            }),
          },
        ]
      : []),
  ];
}

function skillResult(value: unknown) {
  const result = record(value);
  if (result?.kind === 'loaded') {
    const metadata = record(result.metadata);
    return [
      ...section('Skill', metadata?.name),
      ...section('Instructions', result.instructions),
      ...(result.next
        ? [{ label: tr('Instructions'), text: tr('More instructions are available.') }]
        : []),
    ];
  }
  if (result?.kind === 'resource') {
    return [
      ...section('File', result.path, 'code'),
      ...section('Resource contents', result.content, 'code'),
      ...(result.next
        ? [{ label: tr('Resource contents'), text: tr('More lines are available.') }]
        : []),
    ];
  }
  if (result?.kind === 'changed')
    return [
      { label: tr('Skills'), text: tr('The skill catalog changed.'), tone: 'warning' as const },
    ];
  if (result?.kind === 'unavailable' || result?.kind === 'resource_unavailable')
    return [
      { label: tr('Skill'), text: tr('Skill content unavailable'), tone: 'warning' as const },
    ];
  return null;
}

const questionClosures = {
  steered: 'A new message closed the question.',
  run_stopped: 'The response was stopped.',
  run_terminal: 'The response ended.',
  producer_cancelled: 'The question was cancelled.',
  timed_out: 'The question timed out.',
  host_restarted: 'The Host restarted.',
  provider_disconnected: 'The provider disconnected.',
} as const;

function questionResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (result?.kind === 'answered' && Array.isArray(result.answers)) {
    return result.answers.flatMap((item: unknown) => {
      const answer = record(item);
      if (typeof answer?.question !== 'string') return [];
      return [
        {
          label: answer.question,
          text: typeof answer.answer === 'string' ? answer.answer : tr('Skipped'),
        },
      ];
    });
  }
  if (result?.kind === 'closed') {
    const reason = result.reason;
    return [
      {
        label: tr('Question closed'),
        text: tr(
          typeof reason === 'string' && Object.hasOwn(questionClosures, reason)
            ? questionClosures[reason as keyof typeof questionClosures]
            : 'The question was closed.',
        ),
        tone: 'warning',
      },
    ];
  }
  return result?.kind === 'rejected'
    ? [
        {
          label: tr('Question rejected'),
          text: tr(result.reason === 'invalid_input' ? 'Invalid question' : 'Question unavailable'),
          tone: 'error',
        },
      ]
    : null;
}

export const serviceToolPresentations: Record<string, ActivityPresentation> = {
  'maka.workspace.Processes@1/health': {
    title: () => tr('Check background process'),
    icon: 'terminal',
    arguments: (value) => section('Requested URL', record(value)?.url),
    result: healthResult,
  },
  'maka.skills.Library@1/search': {
    title: () => tr('Search skills'),
    icon: 'search',
    arguments: (value) => section('Search query', record(value)?.query),
    result: skillMatches,
  },
  'maka.skills.Library@1/load': {
    title: () => tr('Read skill'),
    icon: 'file',
    arguments: (value, { returned }) => {
      if (returned) return [];
      const input = record(value);
      return [
        ...section('Skill', input?.name),
        ...section('File', record(input?.resource)?.path, 'code'),
      ];
    },
    result: skillResult,
  },
  'maka.interactions.Questions@1/ask': {
    title: () => tr('Ask you a question'),
    icon: 'inbox',
    arguments: (value, { returned }) => {
      if (returned) return [];
      const questions = record(value)?.questions;
      if (!Array.isArray(questions)) return null;
      return questions.flatMap((item: unknown) => {
        const question = record(item);
        return section('Question', question?.question);
      });
    },
    result: questionResult,
  },
  'maka.workspace.Computer@1/desktop': {
    title: () => 'Desktop',
    icon: 'app',
    arguments: (value) => computerArguments('desktop', value),
    result: computerResult,
  },
  'maka.workspace.Computer@1/bakadive': {
    title: () => 'bakadive',
    icon: 'app',
    arguments: (value) => section('Goal', record(value)?.goal),
    result: computerResult,
  },
  'maka.workspace.Computer@1/browser': {
    title: () => 'Browser',
    icon: 'globe',
    arguments: (value) => computerArguments('browser', value),
    result: computerResult,
  },
  'maka.notes.Notes@1/list': {
    title: () => tr('List notes'),
    icon: 'note',
    arguments: (value) => section('Search query', record(value)?.query),
    result: noteListResult,
  },
  'maka.notes.Notes@1/read': {
    title: () => tr('Read note'),
    icon: 'note',
    arguments: (value, { returned }) =>
      returned ? [] : section('Note', record(value)?.id, 'code'),
    result: noteReadResult,
  },
  'maka.notes.Notes@1/write': {
    title: () => tr('Write note'),
    icon: 'note',
    arguments: noteWriteArguments,
    result: noteWriteResult,
  },
};

function noteLabel(doc: Record<string, unknown>): string {
  const title = typeof doc.title === 'string' && doc.title.trim() ? doc.title.trim() : '';
  const id = typeof doc.id === 'string' ? doc.id : '';
  return title && id && title !== id ? `${title} (${id})` : title || id;
}

function noteListResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (!Array.isArray(result?.notes)) return null;
  const rows = result.notes.flatMap((item: unknown) => {
    const note = record(item);
    if (!note || typeof note.id !== 'string') return [];
    const label = noteLabel(note);
    const meta = [
      typeof note.status === 'string' && note.status ? note.status : '',
      Array.isArray(note.tags) && note.tags.length
        ? note.tags
            .filter((t): t is string => typeof t === 'string')
            .map((t) => `#${t}`)
            .join(' ')
        : '',
    ]
      .filter(Boolean)
      .join(' · ');
    return [meta ? `${label} — ${meta}` : label];
  });
  if (rows.length === 0) return [{ label: tr('Notes'), text: tr('No matching notes') }];
  return [{ label: tr('{count} notes', { count: rows.length }), text: rows.join('\n') }];
}

function noteReadResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (!result || !('note' in result)) return null;
  if (result.note === null)
    return [{ label: tr('Note'), text: tr('Note not found'), tone: 'warning' }];
  return noteDocResult(result.note, null, true);
}

function noteDocResult(
  raw: unknown,
  statusKey: MessageKey | null,
  includeContent: boolean,
): ToolSection[] | null {
  const doc = record(raw);
  if (!doc || typeof doc.id !== 'string') return null;
  const sections: ToolSection[] = [
    {
      label: statusKey ? tr(statusKey) : tr('Note'),
      text: noteLabel(doc),
    },
  ];
  if (includeContent && typeof doc.content === 'string') {
    sections.push({
      label: tr('Notes'),
      text: doc.content || tr('Empty note.'),
      style: doc.content ? 'code' : undefined,
    });
  }
  return sections;
}

function noteEditResult(value: unknown, includeContent: boolean): ToolSection[] | null {
  const result = record(value);
  if (result?.kind === 'updated') return noteDocResult(result.note, 'Note updated', includeContent);
  if (result?.kind === 'conflict') {
    const current = record(result.current);
    return [
      {
        label: tr('Status'),
        text: current
          ? `${tr('Note revision conflict')} · ${noteLabel(current)}`
          : tr('Note revision conflict'),
        tone: 'warning',
      },
    ];
  }
  if (result?.kind === 'not_found')
    return [{ label: tr('Status'), text: tr('Note not found'), tone: 'warning' }];
  return null;
}

function notePatchArguments(value: unknown): ToolProjection | null {
  const input = record(value);
  if (
    typeof input?.id !== 'string' ||
    typeof input.oldString !== 'string' ||
    typeof input.newString !== 'string'
  )
    return null;
  return {
    kind: 'change',
    value: {
      phase: 'requested',
      operation: 'edit',
      path: input.id,
      before: input.oldString,
      after: input.newString,
    },
  };
}

function noteWriteArguments(
  value: unknown,
  context: { returned: boolean },
): ToolSection[] | ToolProjection | null {
  const input = record(value);
  if (!input) return null;
  if (input.action === 'patch') return notePatchArguments(input);
  if (input.action === 'move') {
    if (typeof input.id !== 'string' || typeof input.targetId !== 'string') return null;
    return [{ label: tr('Move note'), text: `${input.id} → ${input.targetId}`, style: 'code' }];
  }
  if (context.returned) return [];
  return [...section('Note', input.title ?? input.id), ...section('Notes', input.content, 'code')];
}

function noteWriteResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (result?.kind === 'created') return noteDocResult(result.note, 'Note created', true);
  if (result?.kind === 'updated') return noteDocResult(result.note, 'Note updated', true);
  if (result?.kind === 'patched') return noteDocResult(result.note, 'Note updated', false);
  if (result?.kind === 'moved') return noteDocResult(result.note, 'Note moved', false);
  return noteEditResult(value, false);
}

function formatComputerTarget(value: unknown): string {
  if (typeof value === 'string') return value;
  if (Array.isArray(value) && value.length === 2) {
    return `[${Math.round(Number(value[0]))}, ${Math.round(Number(value[1]))}]`;
  }
  const obj = record(value);
  if (!obj) return '';
  if (typeof obj.app === 'string' && obj.app) {
    return typeof obj.windowId === 'number' ? `${obj.app} (w${obj.windowId})` : obj.app;
  }
  return typeof obj.windowId === 'number' ? `w${obj.windowId}` : '';
}

function formatComputerStep(raw: unknown): string {
  const step = record(raw);
  if (!step || typeof step.op !== 'string') return '';
  switch (step.op) {
    case 'open':
      return typeof step.app === 'string'
        ? `open ${step.app}`
        : typeof step.url === 'string'
          ? `open ${step.url}`
          : 'open';
    case 'navigate':
      return typeof step.url === 'string' ? `navigate ${step.url}` : 'navigate';
    case 'tabs':
      return [step.action ?? 'list', typeof step.tab === 'string' ? step.tab : '']
        .filter(Boolean)
        .join(' ');
    case 'move':
      return `move ${formatComputerTarget(step.target)}`.trim();
    case 'click':
      return `click ${formatComputerTarget(step.target)}`.trim();
    case 'type': {
      const text = typeof step.text === 'string' ? step.text : '';
      const preview = text.length > 40 ? `${text.slice(0, 40)}…` : text;
      const target = formatComputerTarget(step.target);
      return `type ${JSON.stringify(preview)}${target ? ` → ${target}` : ''}`;
    }
    case 'press':
      return typeof step.keys === 'string' ? `press ${step.keys}` : 'press';
    case 'hold': {
      const target = typeof step.target === 'string' ? step.target : '';
      const at = formatComputerTarget(step.at);
      return `hold ${target}${at ? ` @ ${at}` : ''}`.trim();
    }
    case 'release':
      return typeof step.target === 'string' ? `release ${step.target}` : 'release';
    case 'scroll':
      return `scroll (${Number(step.dx ?? 0)}, ${Number(step.dy ?? 0)})`;
    case 'drag': {
      const pts: string[] = [];
      const from = formatComputerTarget(step.from);
      if (from) pts.push(from);
      if (Array.isArray(step.path)) {
        for (const p of step.path) {
          const s = formatComputerTarget(p);
          if (s) pts.push(s);
        }
      }
      const to = formatComputerTarget(step.to);
      if (to) pts.push(to);
      return pts.length > 3
        ? `drag ${pts[0]} → … (${pts.length} pts) → ${pts[pts.length - 1]}`
        : `drag ${pts.join(' → ')}`.trim();
    }
    case 'inspect':
      return Array.isArray(step.rect) ? `inspect [${step.rect.join(', ')}]` : 'inspect';
    case 'wait':
      return `wait ${Number(step.ms ?? 0)}ms`;
    case 'eval_js': {
      const script = typeof step.script === 'string' ? step.script.trim().replace(/\s+/g, ' ') : '';
      return `eval_js ${script.length > 60 ? `${script.slice(0, 60)}…` : script}`;
    }
    case 'observe':
      return typeof step.include === 'string' && step.include !== 'auto'
        ? `observe (${step.include})`
        : 'observe';
    default:
      return step.op;
  }
}

function computerArguments(kind: 'desktop' | 'browser', value: unknown): ToolSection[] | null {
  const input = record(value);
  if (!input) return null;
  const sections: ToolSection[] = [];
  const target = formatComputerTarget(kind === 'browser' ? input.tab : input.target);
  if (target) {
    sections.push({
      label: displayText({
        fallback: kind === 'browser' ? 'Tab' : 'Target',
        translations: {
          'zh-CN': kind === 'browser' ? '标签页' : '目标',
          'zh-TW': kind === 'browser' ? '分頁' : '目標',
        },
      }),
      text: target,
    });
  }
  const steps = Array.isArray(input.steps)
    ? input.steps.map(formatComputerStep).filter(Boolean)
    : [];
  if (steps.length > 0) {
    sections.push({
      label: displayText({
        fallback: 'Steps',
        translations: { 'zh-CN': '步骤', 'zh-TW': '步驟' },
      }),
      text: steps.map((line, i) => (steps.length > 1 ? `${i + 1}. ${line}` : line)).join('\n'),
      style: 'code',
    });
  }
  return sections.length > 0 ? sections : null;
}

function computerResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (!result) return null;
  const parts: string[] = [];
  if (typeof result.target === 'string' && result.target) parts.push(result.target);
  if (typeof result.executed === 'number') {
    parts.push(
      displayText({
        fallback: `${result.executed} executed`,
        translations: {
          'zh-CN': `已执行 ${result.executed} 步`,
          'zh-TW': `已執行 ${result.executed} 步`,
        },
      }),
    );
  }
  if (Array.isArray(result.elements) && result.elements.length > 0) {
    parts.push(
      displayText({
        fallback: `${result.elements.length} elements`,
        translations: {
          'zh-CN': `${result.elements.length} 个元素`,
          'zh-TW': `${result.elements.length} 個元素`,
        },
      }),
    );
  }
  const frame = record(result.frame);
  if (frame && typeof frame.width === 'number' && typeof frame.height === 'number') {
    parts.push(`${frame.width}×${frame.height}`);
  }
  const sections: ToolSection[] = [];
  if (parts.length > 0) {
    sections.push({ label: tr('Results'), text: parts.join(' · ') });
  }
  const stop = record(result.stop);
  if (stop && typeof stop.reason === 'string') {
    sections.push({
      label: displayText({
        fallback: 'Stopped',
        translations: { 'zh-CN': '中断原因', 'zh-TW': '中斷原因' },
      }),
      text: stop.reason,
      tone: 'warning',
    });
  }
  if (typeof result.error === 'string' && result.error.trim()) {
    sections.push({ label: tr('Error'), text: result.error, tone: 'error' });
  }
  return sections.length > 0 ? sections : null;
}
