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

const pathUtf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

function decodePathUtf8(bytes: Uint8Array): string | undefined {
  try {
    return pathUtf8.decode(bytes);
  } catch (cause) {
    if (!(cause instanceof TypeError)) throw cause;
    return undefined; // Git paths may contain arbitrary non-UTF-8 bytes.
  }
}

export function escapePathText(text: string): string {
  return text.replaceAll('\\', '\\\\');
}

// A shared path spelling for list keys and quote labels: literal backslashes
// are doubled, so an octal escape always denotes an undecodable byte.
export function formatFilePath(bytes: Uint8Array): string {
  const text = decodePathUtf8(bytes);
  if (text !== undefined) return escapePathText(text);

  let path = '';
  for (let i = 0; i < bytes.length; ) {
    const first = bytes[i];
    const width = first < 0x80 ? 1 : first < 0xe0 ? 2 : first < 0xf0 ? 3 : 4;
    const scalar = decodePathUtf8(bytes.subarray(i, i + width));
    if (scalar === undefined) {
      path += '\\' + first.toString(8).padStart(3, '0');
      i += 1;
    } else {
      path += escapePathText(scalar);
      i += width;
    }
  }
  return path;
}

export function clipboardFilePath(display: string): string {
  // An unpaired backslash marks an undecodable byte. Keep that spelling intact.
  return /^(?:[^\\]|\\\\)*$/.test(display) ? display.replaceAll('\\\\', '\\') : display;
}

export function workspaceLeaf(path: string | undefined): string | undefined {
  const separator = path && /^(?:[A-Za-z]:[\\/]|\\\\)/.test(path) ? /[\\/]/ : '/';
  return path?.split(separator).filter(Boolean).pop();
}
