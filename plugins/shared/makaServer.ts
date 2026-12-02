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

export type ServerEnrollment = {
  serverUrl: string;
  inviteToken: string;
  certSha256?: string;
  deviceName: string;
};

export type MirrorRequest =
  | { kind: 'projects' }
  | { kind: 'search'; query: string }
  | { kind: 'sessions'; rootId?: string; repoIdentity?: string; cursor?: unknown }
  | { kind: 'transcript'; rootId: string; sessionId: string; cursor?: unknown };

export type MirrorReply =
  | { kind: 'ready'; value: unknown }
  | { kind: 'changed' }
  | { kind: 'too_large' };

export type MirrorReader = (request: MirrorRequest) => Promise<MirrorReply>;
export type SessionRef = { rootId: string; sessionId: string; kind: 'agent' | 'room' };
export type MirroredSession = SessionRef & {
  title: string;
  projectId: string | null;
};
export type MirrorMessage = { messageId: string; role: string; bodyText: string };
export type MirrorTranscript = MirroredSession & {
  messages: MirrorMessage[];
  nextCursor: unknown | null;
  lastSyncedAtMs: number;
};
type MirrorCoverage = { rootId: string; lastSyncedAtMs: number | null };
export type MirrorSessions = {
  coverage: MirrorCoverage[];
  sessions: MirroredSession[];
  nextCursor: unknown | null;
};
export type MirrorProjects = {
  projects: {
    checkouts: {
      rootId: string;
      projectId: string;
      name: string;
      repoIdentity: string | null;
    }[];
  }[];
};
export type MirrorSearch = {
  hits: { rootId: string; sessionId: string; title: string; snippet: string }[];
};

export async function mirrorPage(
  read: MirrorReader,
  request: MirrorRequest,
): Promise<{
  reply: MirrorReply;
  restarted: boolean;
}> {
  const reply = await read(request);
  if (reply.kind === 'changed' && 'cursor' in request && request.cursor != null) {
    return { reply: await read({ ...request, cursor: undefined }), restarted: true };
  }
  return { reply, restarted: false };
}
