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

// PDF.js reports line endings as hasEOL on text items and as <br> in the text layer.
// Count each separator in search offsets without adding anything to the displayed spans.
export class PdfFindText {
  private readonly parts: string[] = [];
  private length = 0;
  private lineBreak = false;

  endLine(): void {
    this.lineBreak = true;
  }

  append(text: string): number {
    if (!text) return this.length;
    // Keep hyphenated words and ideographic or kana lines searchable without a space.
    if (
      this.lineBreak &&
      /[^\s\p{Ideographic}\u3040-\u30ff-]$/u.test(this.parts.at(-1) ?? '') &&
      /^\S/.test(text)
    ) {
      this.parts.push(' ');
      this.length++;
    }
    this.lineBreak = false;
    const start = this.length;
    this.parts.push(text);
    this.length += text.length;
    return start;
  }

  toString(): string {
    return this.parts.join('');
  }
}
