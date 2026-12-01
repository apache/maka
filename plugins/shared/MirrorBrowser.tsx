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

import { cleanup, effect, Scroll, signal, Text, View } from 'nsh';
import { Button, Input } from 'nsh/base';
import {
  mirrorPage,
  type MirrorReader,
  type MirrorMessage,
  type MirrorProjects,
  type MirrorSearch,
  type MirroredSession,
  type MirrorSessions,
  type MirrorTranscript,
  type SessionRef,
} from './makaServer';

type Labels = {
  title: string;
  offline: string;
  synced(timestamp: number): string;
  projects: string;
  sessions: string;
  search: string;
  next: string;
  back: string;
  retry: string;
  empty: string;
  changed: string;
  tooLarge: string;
};

export function MirrorBrowser(props: {
  rootId?: string;
  session(): SessionRef | null;
  open(session: SessionRef): void;
  back?(): void;
  hostName(rootId: string): string;
  read: MirrorReader;
  labels(): Labels;
  color: string;
  secondary: string;
}) {
  const cursor = signal<unknown | null>(null);
  const lastSynced = signal<number | null>(null);
  const messages = signal<MirrorMessage[]>([]);
  const sessions = signal<MirroredSession[]>([]);
  const projects = signal<MirrorProjects['projects']>([]);
  const project = signal<{ rootId: string; projectId: string; repoIdentity: string | null } | null>(
    null,
  );
  const hits = signal<MirrorSearch['hits'] | null>(null);
  const query = signal('');
  const title = signal('');
  const failure = signal('');
  const busy = signal(false);
  let generation = 0;
  cleanup(() => {
    generation++;
  });

  const load = async (more = false) => {
    const id = ++generation;
    const session = props.session();
    const checkout = project();
    const next = more ? cursor() : undefined;
    failure.set('');
    busy.set(true);
    try {
      const { reply, restarted } = await mirrorPage(
        props.read,
        session
          ? {
              kind: 'transcript',
              rootId: session.rootId,
              sessionId: session.sessionId,
              cursor: next,
            }
          : {
              kind: 'sessions',
              rootId: checkout?.rootId ?? props.rootId,
              repoIdentity: checkout?.repoIdentity ?? undefined,
              cursor: next,
            },
      );
      if (id !== generation) return;
      if (reply.kind !== 'ready') {
        failure.set(reply.kind === 'changed' ? props.labels().changed : props.labels().tooLarge);
        return;
      }
      const append = more && !restarted;
      if (session) {
        const value = reply.value as MirrorTranscript;
        cursor.set(value.nextCursor);
        lastSynced.set(value.lastSyncedAtMs);
        title.set(value.title);
        messages.set(append ? [...messages(), ...value.messages] : value.messages);
      } else {
        const value = reply.value as MirrorSessions;
        const root = checkout?.rootId ?? props.rootId;
        lastSynced.set(
          value.coverage.find((source) => source.rootId === root)?.lastSyncedAtMs ?? null,
        );
        const items = checkout
          ? value.sessions.filter((row) => row.projectId === checkout.projectId)
          : value.sessions;
        cursor.set(value.nextCursor);
        sessions.set(append ? [...sessions(), ...items] : items);
      }
    } catch (reason) {
      if (id === generation) failure.set(String(reason));
    } finally {
      if (id === generation) busy.set(false);
    }
  };

  effect(() => {
    props.session();
    props.rootId;
    project();
    cursor.set(null);
    messages.set([]);
    sessions.set([]);
    lastSynced.set(null);
    title.set('');
    hits.set(null);
    void load();
  });

  effect(() => {
    if (props.session()) return;
    let live = true;
    cleanup(() => {
      live = false;
    });
    void props
      .read({ kind: 'projects' })
      .then((reply) => {
        if (live && reply.kind === 'ready') projects.set((reply.value as MirrorProjects).projects);
      })
      .catch((reason) => {
        if (live) failure.set(String(reason));
      });
  });

  const search = async () => {
    const text = query().trim();
    if (!text) {
      hits.set(null);
      return;
    }
    const id = ++generation;
    busy.set(true);
    failure.set('');
    try {
      const reply = await props.read({ kind: 'search', query: text });
      if (id !== generation) return;
      if (reply.kind === 'ready') hits.set((reply.value as MirrorSearch).hits);
      else failure.set(reply.kind === 'changed' ? props.labels().changed : props.labels().tooLarge);
    } catch (reason) {
      if (id === generation) failure.set(String(reason));
    } finally {
      if (id === generation) busy.set(false);
    }
  };

  const openHit = async (hit: MirrorSearch['hits'][number]) => {
    const id = ++generation;
    busy.set(true);
    failure.set('');
    try {
      const reply = await props.read({
        kind: 'transcript',
        rootId: hit.rootId,
        sessionId: hit.sessionId,
      });
      if (id !== generation) return;
      if (reply.kind === 'ready') {
        const { rootId, sessionId, kind } = reply.value as MirrorTranscript;
        props.open({ rootId, sessionId, kind });
      } else
        failure.set(reply.kind === 'changed' ? props.labels().changed : props.labels().tooLarge);
    } catch (reason) {
      if (id === generation) failure.set(String(reason));
    } finally {
      if (id === generation) busy.set(false);
    }
  };

  const action = (label: string, press: () => void, detail?: string) => (
    <Button
      accessibilityLabel={label}
      onPress={press}
      style={{ minHeight: 36, paddingVertical: 7, alignItems: 'stretch' }}
    >
      <Text style={{ color: props.color }}>{label}</Text>
      <If when={detail}>
        <Text style={{ color: props.secondary, fontSize: 12 }}>{detail}</Text>
      </If>
    </Button>
  );
  return (
    <View style={{ flex: 1, minHeight: 0, padding: 16, gap: 8 }}>
      <Text style={{ color: props.color, fontWeight: '600', fontSize: 17 }}>
        {title() || props.labels().title}
      </Text>
      <If when={props.session() || props.rootId}>
        <Text style={{ color: props.secondary }}>{props.labels().offline}</Text>
      </If>
      <If when={lastSynced() !== null}>
        <Text style={{ color: props.secondary }}>{props.labels().synced(lastSynced()!)}</Text>
      </If>
      <If when={!props.session()}>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <Input
            accessibilityLabel={props.labels().search}
            placeholder={props.labels().search}
            value={query()}
            onChange={({ value }) => query.set(value)}
            style={{ flex: 1 }}
          />
          {action(props.labels().search, () => void search())}
        </View>
      </If>
      <If when={props.session() && props.back}>
        {action(props.labels().back, () => props.back?.())}
      </If>
      <If when={failure()}>
        <Text style={{ color: props.color }}>{failure()}</Text>
        {action(props.labels().retry, () => void (query().trim() && hits() ? search() : load()))}
      </If>
      <Scroll style={{ flex: 1 }}>
        <If
          when={props.session()}
          else={
            <If
              when={hits() !== null}
              else={
                <>
                  <If when={project()}>{action(props.labels().back, () => project.set(null))}</If>
                  <If when={!project()}>
                    <Text style={{ color: props.secondary }}>{props.labels().projects}</Text>
                    <Each
                      of={projects()
                        .flatMap((item) => item.checkouts)
                        .filter((row) => !props.rootId || row.rootId === props.rootId)}
                      key={({ rootId, projectId }) => JSON.stringify([rootId, projectId])}
                    >
                      {(row) =>
                        action(row().name, () => project.set(row()), props.hostName(row().rootId))
                      }
                    </Each>
                  </If>
                  <Text style={{ color: props.secondary }}>{props.labels().sessions}</Text>
                  <Each
                    of={sessions()}
                    key={({ rootId, sessionId }) => JSON.stringify([rootId, sessionId])}
                  >
                    {(row) =>
                      action(row().title, () => props.open(row()), props.hostName(row().rootId))
                    }
                  </Each>
                  <If when={!busy() && sessions().length === 0 && cursor() === null}>
                    <Text style={{ color: props.secondary }}>{props.labels().empty}</Text>
                  </If>
                </>
              }
            >
              {action(props.labels().back, () => {
                query.set('');
                hits.set(null);
              })}
              <Each
                of={hits() ?? []}
                key={({ rootId, sessionId }) => JSON.stringify([rootId, sessionId])}
              >
                {(hit) => action(hit().title, () => void openHit(hit()), hit().snippet)}
              </Each>
              <If when={hits()?.length === 0}>
                <Text style={{ color: props.secondary }}>{props.labels().empty}</Text>
              </If>
            </If>
          }
        >
          <Each of={messages()} key={(message) => message.messageId}>
            {(message) => (
              <View style={{ paddingVertical: 8, gap: 3 }}>
                <Text style={{ color: props.secondary, fontSize: 12 }}>{message().role}</Text>
                <Text style={{ color: props.color, userSelect: 'text' }}>{message().bodyText}</Text>
              </View>
            )}
          </Each>
        </If>
        <If when={hits() === null && cursor() !== null && !busy()}>
          {action(props.labels().next, () => void load(true))}
        </If>
      </Scroll>
    </View>
  );
}
