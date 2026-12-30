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

import { cleanup } from 'nsh';

export function watchFloating<T>(
  opening: Promise<{ next(): Promise<T | null>; close(): Promise<void> }>,
  receive: (value: T) => void | Promise<void>,
  failed: () => void,
) {
  let disposed = false;
  let active: Awaited<typeof opening> | undefined;
  const run = async () => {
    const stream = await opening;
    active = stream;
    try {
      while (!disposed) {
        const value = await stream.next();
        if (disposed) return;
        if (value === null) throw new Error('Desktop subscription ended');
        await receive(value);
      }
    } finally {
      if (active) {
        active = undefined;
        await stream.close();
      }
    }
  };
  cleanup(() => {
    disposed = true;
    if (active) {
      void active.close().catch((reason) => console.warn('Closing desktop subscription', reason));
      active = undefined;
    }
  });
  void run().catch((reason) => {
    if (!disposed) {
      console.warn('Desktop subscription', reason);
      failed();
    }
  });
}
