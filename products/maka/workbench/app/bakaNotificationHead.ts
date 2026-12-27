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

import { cleanup, signal } from 'nsh';
import type { Host, Output } from './host';

type Head = Output<'agent', 'watchBakaOutbox'>;

/** A new connection establishes the cursor without replaying old alerts. */
export function watchBakaHead(host: Pick<Host, 'subscribe'>) {
  const head = signal<Head | null>(null);
  let stopped = false;
  let stream: { next(): Promise<Head | null>; close(): Promise<void> } | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let delay = 250;
  const connect = async () => {
    try {
      const opened = await host.subscribe('agent', 'watchBakaOutbox', { limit: 0 });
      if (stopped) return void (await opened.close());
      stream = opened;
      for (;;) {
        const next = await opened.next();
        if (stopped || !next) break;
        delay = 250;
        head.set(next);
      }
    } catch (reason) {
      if (!stopped) console.warn('Could not observe Baka notifications:', reason);
    } finally {
      const opened = stream;
      stream = undefined;
      if (opened) await opened.close().catch(() => {});
      if (!stopped) {
        head.set(null);
        timer = setTimeout(connect, delay);
        delay = Math.min(delay * 2, 10_000);
      }
    }
  };
  void connect();
  cleanup(() => {
    stopped = true;
    clearTimeout(timer);
    const opened = stream;
    stream = undefined;
    if (opened) void opened.close().catch(() => {});
  });
  return head;
}
