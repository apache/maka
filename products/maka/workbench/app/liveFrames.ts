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

export type LiveImageFrame = {
  mimeType: string;
  dataBase64: string;
  width: number;
  height: number;
};

const MAX_BYTES = 8 << 20;
const MAX_PIXELS = 16 << 20;

export function liveImageUri({ width, height, mimeType, dataBase64 }: LiveImageFrame): string {
  if (mimeType !== 'image/jpeg' && mimeType !== 'image/png')
    throw new Error('Live image frame must be JPEG or PNG');
  if (
    !Number.isInteger(width) ||
    !Number.isInteger(height) ||
    width < 1 ||
    height < 1 ||
    width > 8192 ||
    height > 8192 ||
    width * height > MAX_PIXELS
  )
    throw new Error('Live image frame dimensions exceed the preview limit');
  const padding = dataBase64.endsWith('==') ? 2 : dataBase64.endsWith('=') ? 1 : 0;
  if (Math.floor(((dataBase64.length - padding) * 3) / 4) > MAX_BYTES)
    throw new Error('Live image frame exceeds 8 MiB');
  return 'data:' + mimeType + ';base64,' + dataBase64;
}

type Slot = { id: number; uri: string };
export type LiveFrames = { shown?: Slot; pending?: Slot };

export function frameResult(frames: LiveFrames, id: number, result: 'load' | 'error'): LiveFrames {
  const { shown, pending } = frames;
  if (pending?.id === id) return result === 'load' ? { shown: pending } : {};
  if (shown?.id === id && result === 'error') return { pending };
  return frames;
}
