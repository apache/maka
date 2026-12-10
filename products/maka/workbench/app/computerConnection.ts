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

export type ConnectRoot = {
  rootId: string;
  endpoint: string;
  bearer: string;
  name?: string;
};
export type ConnectSsh = { target: string; copyModelConfig: boolean };
export type ConnectionMethod = 'ssh' | 'server';
export type ComputerConnection =
  | { method: 'ssh'; input: ConnectSsh }
  | { method: 'server'; input: ConnectRoot };

export function defaultConnectionMethod(sshAvailable: boolean): ConnectionMethod {
  return sshAvailable ? 'ssh' : 'server';
}

export function prepareComputerConnection(draft: ComputerConnection): ComputerConnection | null {
  if (draft.method === 'ssh') {
    const target = draft.input.target.trim();
    return target
      ? { method: 'ssh', input: { target, copyModelConfig: draft.input.copyModelConfig } }
      : null;
  }
  const rootId = draft.input.rootId.trim();
  const endpoint = draft.input.endpoint.trim();
  const bearer = draft.input.bearer.trim();
  const name = draft.input.name?.trim() || undefined;
  return rootId && endpoint && bearer
    ? { method: 'server', input: { rootId, endpoint, bearer, name } }
    : null;
}

export function sshRuntimeDependency(method: ConnectionMethod, error: string) {
  if (method !== 'ssh') return undefined;
  const library =
    /error while loading shared libraries: ([-A-Za-z0-9._+]+): cannot open shared object file: No such file or directory/u.exec(
      error,
    )?.[1];
  if (library) return { kind: 'library' as const, library };
  if (/version ['`]GLIBC_[0-9]+(?:[.][0-9]+)+['`] not found/u.test(error)) {
    return { kind: 'libc' as const };
  }
}
