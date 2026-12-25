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

export class PreviewSession<T extends { dispose(): void }> {
  private disposed = false;

  readonly handle: T;

  constructor(handle: T) {
    this.handle = handle;
  }

  dispose() {
    this.disposed = true;
    this.handle.dispose();
  }

  async present(
    source: string,
    current: () => string | null,
    pending: Promise<File | null>,
    addCopy?: (file: File) => boolean | { issue: string },
  ) {
    try {
      const copy = await pending;
      if (this.disposed || current() !== source) return;
      if (copy) {
        const result = addCopy?.(copy);
        if (result !== true) return result || 'previewFailed';
      }
      if (!this.disposed) return null;
    } catch (cause) {
      if (this.disposed) return;
      throw cause;
    }
  }
}
