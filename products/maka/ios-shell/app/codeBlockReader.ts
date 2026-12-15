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

type CodeBlock = { readonly code: string; readonly language?: string };

export function* splitCodeLines(code: string) {
  if (!code) return;
  const breaks = /\r\n?|\n/g;
  let start = 0;
  for (let match = breaks.exec(code); match; match = breaks.exec(code)) {
    yield code.slice(start, match.index);
    start = breaks.lastIndex;
  }
  yield code.slice(start);
}

export function codeBlockReader({ code, language }: CodeBlock) {
  let lineCount = 0;
  for (const _ of splitCodeLines(code)) lineCount++;
  const name = language?.trim();
  return {
    code,
    language: !name || /^(text|txt|plaintext)$/i.test(name) ? null : name,
    lineCount,
  };
}
