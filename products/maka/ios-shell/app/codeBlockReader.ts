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

import type { Clipboard } from 'nsh';

type CodeBlock = { readonly code: string; readonly language?: string };

export function codeBlockReader({ code, language }: CodeBlock) {
  const breaks = /\r\n?|\n/g;
  let lineCount = code ? 1 : 0;
  while (breaks.test(code)) lineCount++;
  const name = language?.trim();
  return {
    code,
    language: !name || /^(text|txt|plaintext)$/i.test(name) ? null : name,
    lineCount,
  };
}

export async function writeCode(
  code: string,
  write: typeof Clipboard.writeText,
  impact: (style: 'light') => void,
): Promise<'Copied' | 'Copy failed'> {
  try {
    if ((await write(code)) === 'failed') return 'Copy failed';
  } catch (cause) {
    console.warn('Could not copy code block', cause);
    return 'Copy failed';
  }
  impact('light');
  return 'Copied';
}
