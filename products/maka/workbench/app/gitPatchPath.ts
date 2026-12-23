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
import { Buffer } from 'buffer';
import type { WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';

// Display labels replace control characters, but DiffView uses the decoded path.
export function workspacePatchPath(path: WorkspacePath, label: string): string {
  return label.includes('\uFFFD')
    ? Buffer.from(path.bytesBase64, 'base64').toString('utf8')
    : label;
}

export function unquoteGitPath(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === '/dev/null') return '';
  let unquoted = trimmed;
  if (unquoted.startsWith('"') && unquoted.endsWith('"')) {
    // Git escapes bytes, not Unicode code points. Decode after joining the octets.
    const bytes = Array.from(
      unquoted.slice(1, -1).matchAll(/([^\\]+)|\\([0-7]{3}|.)/g),
      ([, plain, escape]) =>
        plain !== undefined
          ? Buffer.from(plain)
          : Buffer.from(escape.length === 3 ? [Number.parseInt(escape, 8)] : escape),
    );
    unquoted = Buffer.concat(bytes).toString('utf8');
  }
  if (unquoted.startsWith('a/') || unquoted.startsWith('b/')) {
    return unquoted.slice(2);
  }
  return unquoted;
}
