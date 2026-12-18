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

import { cleanup, effect, signal } from 'nsh';
import type { Host, Output } from './host';
import { isObservationCancelled } from './text';

type SenderSession = { title: string };
export type MessageSenders = {
  session(id: string): SenderSession | null;
  openBeside?(id: string): void;
  rootName?(rootId: string): string;
};

type MetadataPage = Output<'agent', 'watchSessionMetadata'>;
type MetadataSubscription = {
  next(): Promise<MetadataPage | null>;
  close(): Promise<void>;
};

const MAX_METADATA_BATCH = 128;

/** One mounted history window owns only its currently referenced, unknown sources. */
export function createMessageSenders(
  host: Pick<Host, 'subscribe'>,
  ids: () => Iterable<string>,
  known: (id: string) => SenderSession | undefined,
  openBeside: () => MessageSenders['openBeside'],
  rootName?: MessageSenders['rootName'],
): MessageSenders {
  const titles = new Map<string, SenderSession>();
  const revision = signal(0);
  let activeKey = '';
  let activeToken = 0;
  let activeStreams: MetadataSubscription[] = [];

  const stopStreams = () => {
    activeToken += 1;
    const streams = activeStreams;
    activeStreams = [];
    for (const stream of streams) void stream.close().catch(() => {});
  };

  effect(() => {
    const wanted = [...new Set(ids())].filter((id) => !known(id)).sort();
    const wantedSet = new Set(wanted);

    let pruned = false;
    for (const id of [...titles.keys()]) {
      if (!wantedSet.has(id)) {
        titles.delete(id);
        pruned = true;
      }
    }
    if (pruned) revision.set(revision() + 1);

    const key = wanted.join('\0');
    if (key === activeKey) return;
    activeKey = key;
    stopStreams();
    if (wanted.length === 0) return;

    const token = activeToken;
    for (let offset = 0; offset < wanted.length; offset += MAX_METADATA_BATCH) {
      const batch = wanted.slice(offset, offset + MAX_METADATA_BATCH);
      void (async () => {
        for (let reconnects = 0; activeToken === token; ) {
          let stream: MetadataSubscription | null = null;
          try {
            stream = await host.subscribe('agent', 'watchSessionMetadata', {
              sessionIds: batch,
            });
            if (activeToken !== token) {
              await stream.close();
              return;
            }
            activeStreams.push(stream);
            for (;;) {
              const page = await stream.next();
              if (activeToken !== token) return;
              if (page === null) {
                if (reconnects < 5) {
                  reconnects += 1;
                  if (reconnects > 1)
                    await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                  break;
                }
                return;
              }
              reconnects = 0;
              const incoming = new Map(page.sessions.map((item) => [item.id, item.title]));
              let changed = false;
              for (const id of batch) {
                const nextTitle = incoming.get(id);
                const prevTitle = titles.get(id)?.title;
                if (nextTitle === undefined) {
                  if (titles.delete(id)) changed = true;
                } else if (prevTitle !== nextTitle) {
                  titles.set(id, { title: nextTitle });
                  changed = true;
                }
              }
              if (changed) revision.set(revision() + 1);
            }
          } catch (reason) {
            if (activeToken !== token) return;
            if (isObservationCancelled(reason) && reconnects < 5) {
              reconnects += 1;
              if (reconnects > 1)
                await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
              continue;
            }
            return;
          } finally {
            if (stream) {
              const index = activeStreams.indexOf(stream);
              if (index !== -1) activeStreams.splice(index, 1);
              await stream.close().catch(() => {});
            }
          }
        }
      })();
    }
  });

  cleanup(() => {
    activeKey = '';
    stopStreams();
    titles.clear();
  });

  return {
    rootName,
    session(id) {
      revision();
      return known(id) ?? titles.get(id) ?? null;
    },
    get openBeside() {
      return openBeside();
    },
  };
}
