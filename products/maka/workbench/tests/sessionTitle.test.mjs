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

import assert from 'node:assert/strict';
import test from 'node:test';
import { sessionTitleFull, sessionTitleSummary } from '../app/sessionTitle.ts';

const labels = {
  untitled: 'Untitled conversation',
  command: 'Command',
  context: 'Context',
  instructions: 'Instructions',
  skills: 'Skills',
  forkPrefix: 'Fork · ',
};

async function withoutIntlSegmenter(run) {
  const descriptor = Object.getOwnPropertyDescriptor(Intl, 'Segmenter');
  delete Intl.Segmenter;
  try {
    const fallbackModule = await import(
      new URL('../app/sessionTitle.ts?fallback', import.meta.url).href
    );
    return await run(fallbackModule.sessionTitleSummary);
  } finally {
    if (descriptor) Object.defineProperty(Intl, 'Segmenter', descriptor);
  }
}

test('session title summaries strip prompt-template suffixes and markup', () => {
  assert.equal(
    sessionTitleSummary(
      '继续处理交接任务 【若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>。】',
      labels,
    ),
    '继续处理交接任务',
  );
  assert.equal(
    sessionTitleSummary('## Fix the parser\n\nwith tests', labels),
    '## Fix the parser with tests',
  );
  assert.equal(sessionTitleSummary('# Release plan', labels), '# Release plan');
  assert.equal(
    sessionTitleSummary(
      '继续 【若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>。只标记最终交付物，不要标记中间文件；引用仓库里已有的文件时用普通路径或',
      labels,
    ),
    '继续',
  );
  assert.equal(
    sessionTitleSummary('还是未通过审核，排查原因 【若你生成了要交付给用户的文件或图片', labels),
    '还是未通过审核，排查原因',
  );
  assert.equal(
    sessionTitleSummary('  <app-context>  # Context  </app-context> ', labels),
    'Context',
  );
  assert.equal(
    sessionTitleSummary(
      '【若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>。只标记最终交付物。】',
      labels,
    ),
    'Untitled conversation',
  );
  assert.equal(sessionTitleSummary('修复登录【P0】', labels), '修复登录【P0】');
  assert.equal(sessionTitleSummary('发布 v2 【WIP】', labels), '发布 v2 【WIP】');
  assert.equal(
    sessionTitleSummary('比较《论语》中的语气词【若】', labels),
    '比较《论语》中的语气词【若】',
  );
  assert.equal(sessionTitleSummary('Fix issue # 42', labels), 'Fix issue # 42');
  assert.equal(sessionTitleSummary('Use the # tag', labels), 'Use the # tag');
  assert.equal(
    sessionTitleFull('比较《论语》中的语气词【若】', labels),
    '比较《论语》中的语气词【若】',
  );
  assert.equal(sessionTitleSummary('实验【若你】', labels), '实验【若你】');
  assert.equal(
    sessionTitleSummary(
      'Fix <command-name>/clear</command-name> parsing in transcript import',
      labels,
    ),
    'Fix /clear parsing in transcript import',
  );
  assert.equal(sessionTitleSummary('Fix <Button> crash', labels), 'Fix <Button> crash');
  assert.equal(sessionTitleSummary('Check if a <b then c > d', labels), 'Check if a <b then c > d');
  assert.equal(
    sessionTitleSummary('می\u200cخواهم این باگ را رفع کنم', labels),
    'می‌خواهم این باگ را رفع کنم',
  );
  assert.equal(sessionTitleSummary('👨\u200d💻 Fix bug', labels), '👨‍💻 Fix bug');
  assert.equal(sessionTitleSummary('\u200b  ', labels), 'Untitled conversation');
});

test('session title summaries recognize system wrappers and bound long titles', () => {
  assert.equal(sessionTitleSummary('<skills_instructions> ## Skills ...', labels), 'Skills');
  assert.equal(sessionTitleSummary('<environment_context> repo', labels), 'Context');
  assert.equal(sessionTitleSummary('Fork · <environment_context> repo', labels), 'Fork · Context');
  assert.equal(
    sessionTitleSummary('Fork · <skills_instructions> ## Skills ...', labels),
    'Fork · Skills',
  );
  assert.equal(
    sessionTitleFull('Fork · <command-name>/clear</command-name>', labels),
    'Fork · /clear',
  );
  assert.equal(
    sessionTitleSummary('分支 · <environment_context> repo', {
      ...labels,
      forkPrefix: 'Abzweigung · ',
    }),
    '分支 · Context',
  );
  assert.equal(
    sessionTitleSummary('Investigate · <environment_context> truncation', labels),
    'Investigate · truncation',
  );
  assert.equal(
    sessionTitleSummary(
      '<command-name>/clear</command-name> <command-message>clear</command-message>',
      labels,
    ),
    '/clear',
  );
  assert.equal(sessionTitleSummary('<command-name>/compact', labels), '/compact');
  assert.equal(
    sessionTitleFull(
      'You are Codex, an agent based on GPT-6. You and the user share one workspace, and your job is to collaborate.',
      labels,
    ),
    'You are Codex, an agent based on GPT-6. You and the user share one workspace, and your job is to collaborate.',
  );
  assert.equal(
    sessionTitleSummary(
      'You are running as a service and the database cannot see the home directory',
      labels,
    ),
    'You are running as a service and the database cannot see the home directory',
  );
  const long = sessionTitleSummary('a'.repeat(90), labels);
  assert.equal(Array.from(long).length, 80);
  assert.equal(long.endsWith('…'), true);
  assert.equal(
    sessionTitleFull(
      `  a   b 【若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>。】 `,
      labels,
    ),
    'a b',
  );
  assert.equal(
    sessionTitleSummary(
      'a'.repeat(72) +
        ' 【若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>。】',
      labels,
    ),
    'a'.repeat(72),
  );
  assert.equal(
    sessionTitleSummary(
      Array.from(
        'a'.repeat(72) +
          ' 【若你生成了要交付给用户的文件或图片，请在最终回复中对每个文件单独一行写 MEDIA:<绝对路径>。】',
      )
        .slice(0, 80)
        .join(''),
      labels,
    ),
    'a'.repeat(72),
  );
  assert.equal(sessionTitleSummary('a'.repeat(77) + ' 【若', labels), 'a'.repeat(77));
  assert.equal(
    sessionTitleSummary('<user_shell_command> ' + 'a'.repeat(56) + ' 【若', labels),
    'a'.repeat(56),
  );
  assert.equal(
    sessionTitleSummary('## ' + 'a'.repeat(74) + ' 【若', labels),
    '## ' + 'a'.repeat(74),
  );
  assert.equal(sessionTitleSummary('a'.repeat(78) + ' 【', labels), 'a'.repeat(78));
  assert.equal(sessionTitleSummary('a'.repeat(78) + '👩🏽x', labels), 'a'.repeat(78) + '…');
  assert.equal(sessionTitleSummary('a'.repeat(77) + '👨‍💻x', labels), 'a'.repeat(77) + '…');
  assert.equal(sessionTitleSummary('a'.repeat(77) + 'क्षz', labels), 'a'.repeat(77) + '…');
  assert.equal(sessionTitleSummary('a'.repeat(76) + 'क्षzz', labels), 'a'.repeat(76) + 'क्ष…');
  assert.equal(sessionTitleSummary('a'.repeat(50) + ' 【若', labels), 'a'.repeat(50) + ' 【若');
  assert.equal(sessionTitleFull('<skills_instructions> ## Skills ...', labels), 'Skills');
  assert.equal(
    sessionTitleFull(
      '<command-name>/clear</command-name> <command-message>clear</command-message>',
      labels,
    ),
    '/clear',
  );
});

test('session title fallback matches Segmenter for conjoining Hangul jamo', async () => {
  const oldHangul = '\u1112\u119e\u11ab';
  const extendedHangul = '\ua960\ud7b0\ud7cb';
  const repeatedOldHangul = '\u1112\u1112\u119e\u119e\u11ab\u11ab';
  const titles = [
    'a'.repeat(77) + oldHangul + '말',
    'a'.repeat(76) + oldHangul + '말말',
    'a'.repeat(77) + extendedHangul + '말',
    'a'.repeat(76) + extendedHangul + '말말',
    'a'.repeat(73) + repeatedOldHangul + '말말',
  ];
  const expected = [
    'a'.repeat(77) + '…',
    'a'.repeat(76) + oldHangul + '…',
    'a'.repeat(77) + '…',
    'a'.repeat(76) + extendedHangul + '…',
    'a'.repeat(73) + repeatedOldHangul + '…',
  ];
  const fallback = await withoutIntlSegmenter((summary) =>
    titles.map((title) => summary(title, labels)),
  );
  const segmented = titles.map((title) => sessionTitleSummary(title, labels));
  assert.deepEqual(fallback, expected);
  assert.deepEqual(fallback, segmented);
});
