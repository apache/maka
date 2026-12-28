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

export const NEW_CHAT_CONNECT_TIMEOUT_MS = 15_000;

export function isPendingDeepLink(link: { target: string } | null | undefined): boolean {
  return (
    link?.target === 'session' || link?.target === 'newChat' || link?.target === 'restoreMirror'
  );
}

export interface NewChatLinkWaitOptions<TLink> {
  link: TLink;
  currentLink: () => TLink | null;
  clearLink: () => void;
  isConnecting: () => boolean;
  unchanged: () => boolean;
  open: () => void;
  effect: (fn: () => void) => void;
  cleanup: (fn: () => void) => void;
  untracked: <T>(fn: () => T) => T;
  timeoutMs?: number;
  setTimer?: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimer?: (timer: ReturnType<typeof setTimeout>) => void;
}

export function followNewChatLink<TLink>(options: NewChatLinkWaitOptions<TLink>): void {
  const {
    link,
    currentLink,
    clearLink,
    isConnecting,
    unchanged,
    open,
    effect,
    cleanup,
    untracked,
    timeoutMs = NEW_CHAT_CONNECT_TIMEOUT_MS,
    setTimer = setTimeout,
    clearTimer = clearTimeout,
  } = options;
  if (!isConnecting()) {
    if (currentLink() === link) open();
    return;
  }
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const stopTimer = () => {
    if (timer === undefined) return;
    clearTimer(timer);
    timer = undefined;
  };
  const expire = () => {
    timer = undefined;
    if (disposed || currentLink() !== link) return;
    disposed = true;
    clearLink();
  };
  cleanup(() => {
    disposed = true;
    stopTimer();
  });
  timer = setTimer(expire, timeoutMs);
  effect(() => {
    if (disposed || currentLink() !== link) {
      stopTimer();
      return;
    }
    if (!unchanged()) {
      disposed = true;
      stopTimer();
      untracked(clearLink);
      return;
    }
    if (isConnecting()) return;
    disposed = true;
    stopTimer();
    untracked(open);
  });
}

export function followScanLink(
  ready: () => boolean,
  currentLink: () => { target: string } | null,
  paired: () => boolean,
  openModal: () => void,
) {
  if (ready() && currentLink()?.target === 'scan' && paired()) openModal();
}

export function consumeUnpairedRootLink(
  link: { target: string } | null,
  clear: () => void,
): boolean {
  if (link?.target !== 'chats' && link?.target !== 'newChat' && link?.target !== 'pending')
    return false;
  clear();
  return true;
}

export type SessionLink = {
  target: 'session';
  rootId?: string;
  sessionId: string;
  sourceRoot?: string;
  binding?: string;
};

export function sessionLink(url: string, sourceRoot?: string): SessionLink | undefined {
  const match = /^maka:\/\/(?:root\/([a-f0-9]{64})\/)?session\/([A-Za-z0-9_-]+)$/.exec(url);
  if (match)
    return {
      target: 'session',
      rootId: match[1] ?? sourceRoot,
      sessionId: match[2]!,
      sourceRoot,
    };
}

export function allowsSessionHost(
  link: SessionLink,
  host: { rootId: string; mirrored?: boolean; ephemeral?: boolean },
) {
  // An explicit URL must not grant access to a different server or temporary connection.
  return host.rootId === link.sourceRoot || (!host.mirrored && !host.ephemeral);
}
