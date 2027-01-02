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

import { host } from 'maka/host';
import type { ConnectRoot, ConnectSsh } from './computerConnection';
import type { Method, Input, Output, RecentModel } from './host';
import type { PendingRootWrite, RootMutationReply, RootWrite, RootWriteMethod } from './rootWrites';
import type { RootInfo, WslEnvironmentInfo } from './scopedRoots';

type Endpoint = 'agent' | 'settings';
export type RootSubscription<T> = {
  next(): Promise<T | null>;
  close(): Promise<void>;
};

// The native RootInfo constructor only emits the two Root kinds.
export const scopeRoot = (rootId: string) => host.scopeRoot(rootId);
export const refreshDirectory = () => host.refreshDirectory();
export const notifyNetworkChange = () =>
  typeof host.notifyNetworkChange === 'function'
    ? host.notifyNetworkChange()
    : host.refreshDirectory();
export const watchRoots = (listener: () => void) => {
  if (typeof host.watchRoots === 'function') {
    host.watchRoots(() => listener());
  }
};
export const enrollServer = (
  input: import('../../../../plugins/shared/makaServer').ServerEnrollment,
) => host.enrollServer(input);
export const readMirror = (input: import('../../../../plugins/shared/makaServer').MirrorRequest) =>
  host.readMirror(input) as Promise<import('../../../../plugins/shared/makaServer').MirrorReply>;

export const listRoots = () => host.listRoots() as Promise<RootInfo[]>;
export const listWslEnvironments = (): Promise<WslEnvironmentInfo[]> =>
  Promise.resolve(typeof host.listWslEnvironments === 'function' ? host.listWslEnvironments() : []);
export const refreshWslEnvironments = (): Promise<WslEnvironmentInfo[]> =>
  typeof host.refreshWslEnvironments === 'function'
    ? host.refreshWslEnvironments()
    : Promise.resolve([]);
export const activateWsl = (distro: string, overrideRoot?: string | null): Promise<RootInfo> =>
  host.activateWsl(distro, overrideRoot ?? null) as Promise<RootInfo>;
export const initialWslDistro = (): string | null => host.initialWslDistro ?? null;
export const connectRoot = (input: ConnectRoot) => host.connectRoot(input) as Promise<RootInfo>;
export const supportsSsh = (): boolean => host.supportsSsh();
export const connectSsh = (input: ConnectSsh): Promise<void> => host.connectSsh(input);
export const pendingRootWrites = (rootId: string) =>
  host.rootPendingWrites(rootId) as Promise<PendingRootWrite[]>;
export const rootRecentModel = (rootId: string): Promise<RecentModel | null> =>
  typeof host.rootRecentModel === 'function'
    ? (host.rootRecentModel(rootId) as Promise<RecentModel | null>)
    : Promise.resolve(null);

export function mutateRoot<M extends RootWriteMethod>(write: RootWrite<M>) {
  return host.rootMutate(
    write.rootId,
    write.operationId,
    'agent',
    write.method,
    write.input,
  ) as Promise<RootMutationReply<M>>;
}

export function rootClient(rootId: string) {
  return {
    query<E extends Endpoint, M extends Method<E, 'query'>>(
      endpoint: E,
      method: M,
      input: Input<E, M>,
    ): Promise<Output<E, M>> {
      return host.rootQuery(rootId, endpoint, method, input) as Promise<Output<E, M>>;
    },
    subscribe<M extends Method<'agent', 'subscription'>>(
      method: M,
      input: Input<'agent', M>,
    ): Promise<RootSubscription<Output<'agent', M>>> {
      return host.rootSubscribe(rootId, 'agent', method, input) as Promise<
        RootSubscription<Output<'agent', M>>
      >;
    },
  };
}

export type RootClient = ReturnType<typeof rootClient>;
