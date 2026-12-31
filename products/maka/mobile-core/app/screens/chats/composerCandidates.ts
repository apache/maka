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

import {
  hasAgentEndpoint,
  type AgentBackendPreference,
  type AgentSession,
  type ServiceMethods,
  watchHost,
} from '../../bridge';
import { tr } from '../../locale';
import { settingsRpc } from '../../state/settings/rpc';
import { modelBackend, readDefaultModel } from '../../state/settings/models';
import { searchConversations } from '../../state/sessionCatalogCore';
import { mentionDirectory } from '../../state/sessions';
import { connectedHosts, hostById } from '../../state/hostPool';
import { formatInlineMention, roomSessionId } from '../../../../workbench/app/roomMessage';
import {
  fileInvocation,
  matchesBakaMentionQuery,
  noteInvocation,
  type CompletionToken,
} from '../../../../../../plugins/agent/composer/ui/composerCompletionSyntax';
import {
  resolveSlashCompletionItems,
  promptTemplateDetail,
} from '../../../../workbench/app/promptTemplatesCore';

export type Command = { trigger: string; title: string; run(): void };
export type Candidate = { title: string; detail?: string } & (
  | { kind: 'session'; id: string; text: string }
  | { kind: 'command'; command: Command }
  | { kind: 'template' | 'insert' | 'directory' | 'history'; text: string }
);

type Request = {
  token: CompletionToken;
  generation: number;
  backend: AgentBackendPreference | null;
  endpoints: readonly string[];
};

let streamId = 0;
export function fileCandidates(
  rootId: string,
  sessionId: string,
  read: Request,
  publish: (rows: Candidate[], done: boolean, error?: unknown) => void,
) {
  const { query } = read.token;
  const slash = query.lastIndexOf('/');
  const directory = slash > 0 ? query.slice(0, slash) : null;
  const term = directory ? query.slice(slash + 1) : query;
  const files = new Map<string, Candidate>();
  const done = (error?: unknown) => publish([...files.values()], true, error);
  const stop = watchHost<ServiceMethods['agent']['fileCandidates']['output']>(
    rootId,
    read.generation,
    'suggest:' + ++streamId,
    'fileCandidates',
    {
      target: { kind: 'session', sessionId },
      directory: directory ? { bytesBase64: Buffer.from(directory).toString('base64') } : null,
      query: !directory && term.length < 2 ? '' : term,
    },
    (batch) => {
      if (!batch) {
        stop();
        done();
        return;
      }
      for (const { path, kind } of batch.entries) {
        const key = path.bytesBase64;
        if (files.has(key)) continue;
        const name = Buffer.from(key, 'base64').toString('utf8');
        if (Buffer.from(name).toString('base64') !== key) continue;
        if (!directory && term.length === 1 && !name.toLowerCase().includes(term.toLowerCase()))
          continue;
        const folder = kind === 'directory';
        const invocation = fileInvocation(name + (folder ? '/' : ''));
        files.set(key, {
          kind: folder ? 'directory' : 'insert',
          text: folder && invocation.startsWith('@"') ? invocation.slice(0, -1) : invocation,
          title: name + (folder ? '/' : ''),
          detail: tr('Files'),
        });
        if (files.size === 12) {
          stop();
          done();
          return;
        }
      }
      publish([...files.values()], false);
    },
    done,
    undefined,
    'agent',
    () => done(),
  );
  return stop;
}

function cached<T>(load: () => Promise<T>) {
  let value: Promise<T> | undefined;
  return () =>
    (value ??= load().catch((error) => {
      value = undefined;
      throw error;
    }));
}

type MentionSession = Pick<AgentSession, 'id' | 'kind' | 'title'> &
  Partial<Pick<AgentSession, 'workspace'>>;

function sessionRow(session: MentionSession, name: string, remoteRoot?: string): Candidate {
  const { id, kind } = session;
  const title = session.title || id;
  const folder = session.workspace?.path?.split(/[\\/]/).filter(Boolean).pop();
  return {
    kind: 'session',
    id,
    title,
    detail: [name, folder, kind === 'agent' ? tr('Chat') : tr('Room')].filter(Boolean).join(' · '),
    text: formatInlineMention(
      roomSessionId(id, remoteRoot),
      remoteRoot ? name + ' · ' + title : title,
      kind,
    ).trimEnd(),
  };
}

export function distinguishSessions(rows: Candidate[]) {
  const counts = new Map<string, number>();
  for (const row of rows) {
    if (row.kind === 'session') counts.set(row.title, (counts.get(row.title) ?? 0) + 1);
  }
  return rows.map((row) =>
    row.kind === 'session' && counts.get(row.title)! > 1
      ? { ...row, detail: row.id.slice(-6) + ' · ' + row.detail }
      : row,
  );
}

export function otherComputerSessions(rootId: string, query: string): Candidate[] {
  const rows: Candidate[] = [];
  const term = query.toLowerCase();
  for (const { host, connection } of connectedHosts()) {
    if (host.rootId === rootId || host.mirrored || host.ephemeral || !hasAgentEndpoint(connection))
      continue;
    const { bakaId, items } = mentionDirectory(host.rootId, connection.generation);
    const name = host.hostName.trim() || host.rootId.slice(0, 12);
    const limit = rows.length + (query ? 6 : 3);
    if (bakaId && matchesBakaMentionQuery(query, name))
      rows.push(sessionRow({ id: bakaId, title: 'Baka', kind: 'agent' }, name, host.rootId));
    const matchHost = name.toLowerCase().includes(term);
    for (const { session } of items) {
      if (session.archived || session.incognito || session.id === bakaId) continue;
      const title = session.title || session.id;
      if (!matchHost && !title.toLowerCase().includes(term)) continue;
      rows.push(sessionRow(session, name, host.rootId));
      if (rows.length >= limit) break;
    }
  }
  return rows;
}

export function candidateSources(rootId: string, sessionId: string) {
  const rpc = settingsRpc(rootId);
  const preferences = cached(() => rpc.query('settings', 'assistantPreferences', {}));
  const roles = cached(() => rpc.query('agent', 'roles', { sessionId }));
  const model = cached(() => readDefaultModel(rpc));
  return (read: Request, commands: Command[], current: () => boolean) => {
    const { token, backend, endpoints } = read;
    const { query } = token;
    const sources: Promise<Candidate[]>[] = [];
    if (token.kind === 'file') {
      const { bakaId, items } = mentionDirectory(rootId, read.generation);
      const name = hostById(rootId)?.hostName ?? rootId.slice(0, 12);
      const local = (session: MentionSession) => sessionRow(session, name);
      const baka =
        bakaId && bakaId !== sessionId
          ? local({ id: bakaId, title: 'Baka', kind: 'agent' })
          : undefined;
      if (!query) {
        const rows: Candidate[] = baka ? [baka] : [];
        for (const { session } of items) {
          if (session.id !== sessionId && session.id !== bakaId && !session.archived)
            rows.push(local(session));
          if (rows.length >= 10) break;
        }
        return [Promise.resolve(rows)];
      }
      const sessions = async (kind: 'agent' | 'room'): Promise<Candidate[]> => {
        const page = await searchConversations(
          (input) => rpc.query('agent', 'list', input),
          kind,
          query,
        );
        const rows: Candidate[] = page.sessions
          .filter((s) => s.id !== sessionId && s.id !== bakaId)
          .slice(0, 6)
          .map(local);
        if (kind === 'agent' && baka && matchesBakaMentionQuery(query)) rows.unshift(baka);
        return rows;
      };
      sources.push(sessions('agent'), sessions('room'));
      if (endpoints.includes('notes'))
        sources.push(
          rpc.query('notes', 'search', { query: query || undefined, limit: 8 }).then(({ notes }) =>
            notes.map((note) => ({
              kind: 'insert' as const,
              text: noteInvocation(note),
              title: note.title || note.id,
              detail: 'note://' + note.id,
            })),
          ),
        );
      sources.push(
        roles().then(({ roles }) =>
          roles
            .filter(
              (r) =>
                !r.overridden &&
                r.availability.kind === 'available' &&
                [r.name, r.slug, r.description].some((value) =>
                  value?.toLowerCase().includes(query.toLowerCase()),
                ),
            )
            .slice(0, 6)
            .map((r) => ({
              kind: 'insert' as const,
              title: r.name,
              detail: tr('Role'),
              text: '[@' + r.name.replace(/([\[\]\\])/g, '\\$1') + '](maka://role/' + r.slug + ')',
            })),
        ),
      );
    } else {
      const settings = endpoints.includes('settings');
      if (token.kind === 'slash') {
        const slash = async (): Promise<Candidate[]> => {
          const prompts = settings ? (await preferences()).promptTemplates : [];
          return slashCandidates(token, commands, prompts);
        };
        return [slash()];
      }
      const skills = async (): Promise<Candidate[]> => {
        let selected = backend;
        if (!selected && settings) {
          const choice = await model();
          if (choice) selected = modelBackend(choice);
        }
        if (!selected || !current()) return [];
        const result = await rpc.query('agent', 'skillCandidates', {
          target: { kind: 'session', sessionId },
          backend: selected,
          query,
        });
        return result.skills.slice(0, 12).map((skill) => ({
          kind: 'insert',
          title: skill.invocation,
          detail: skill.description || skill.name,
          text: skill.invocation,
        }));
      };
      sources.push(skills());
    }
    return sources;
  };
}

export function slashCandidates(
  token: CompletionToken,
  commands: Command[],
  templates: ServiceMethods['settings']['assistantPreferences']['output']['promptTemplates'],
): Candidate[] {
  return resolveSlashCompletionItems(commands, templates, token.query, token.leading)
    .slice(0, 12)
    .map((item) =>
      item.kind === 'command'
        ? {
            kind: 'command',
            command: item.command,
            title: '/' + item.command.trigger,
            detail: item.command.title,
          }
        : {
            kind: 'template',
            title: '/' + item.template.name,
            detail: promptTemplateDetail(item.template),
            text: item.template.content,
          },
    );
}
