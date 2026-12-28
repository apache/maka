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

export async function readPages<T>(
  first: T,
  totalBytes: number,
  firstLimit: number,
  pageBytes: number,
  current: () => boolean,
  read: (offset: number) => Promise<T>,
  accept: (page: T, offset: number) => number,
) {
  let offset = 0;
  let pages = 0;
  let window = 4;
  let batch = [first];
  while (current()) {
    for (const page of batch) {
      const before = offset;
      offset = accept(page, offset);
      if (offset === totalBytes) return true;
      if (++pages >= Math.ceil(totalBytes / pageBytes) + 64)
        throw new Error('Attachment exceeded its page budget');
      // A shortened Host response invalidates speculative offsets, but a
      // complete one-byte workspace probe should still open the full window.
      if (offset - before !== (before === 0 ? firstLimit : pageBytes)) {
        window = 1;
        break;
      }
    }
    const count = Math.min(window, Math.ceil((totalBytes - offset) / pageBytes));
    batch = await Promise.all(
      Array.from({ length: count }, (_, i) => read(offset + i * pageBytes)),
    );
  }
  return false;
}

// StagedFile::new rejects path separators, colons and control characters;
// derive a safe temporary filename while retaining the original workspace path for Host reads.
function workspaceExportName(path: string): string {
  const base = path.split('/').at(-1) ?? '';
  const safe = base.replace(/[\\:\p{Cc}]/gu, '_');
  return !safe || safe === '.' || safe === '..' ? 'file' : safe;
}

export async function exportWorkspaceFile(input: {
  stage: (name: string) => Promise<{
    append(data: string, length: number): Promise<void>;
    share(): Promise<void>;
    dispose(): void;
  }>;
  read: (
    path: { bytesBase64: string },
    offset: number,
    expectedVersion?: string,
  ) => Promise<{
    version: string;
    bytesRead: number;
    dataBase64: string;
    totalBytes: number;
    eof: boolean;
  }>;
  path: string;
  expectedVersion?: string;
  current: () => boolean;
  onProgress: (percent: number) => void;
}): Promise<void> {
  const file = await input.stage(workspaceExportName(input.path));
  try {
    const target = { bytesBase64: Buffer.from(input.path).toString('base64') };
    let offset = 0;
    let version = input.expectedVersion;
    while (input.current()) {
      const page = await input.read(target, offset, version);
      if (!input.current()) return;
      version = page.version;
      await file.append(page.dataBase64, page.bytesRead);
      if (!input.current()) return;
      offset += page.bytesRead;
      if (page.eof) {
        input.onProgress(100);
        await file.share();
        return;
      }
      input.onProgress(
        page.totalBytes > 0 ? Math.min(99, Math.floor((offset * 100) / page.totalBytes)) : 0,
      );
    }
  } finally {
    file.dispose();
  }
}
