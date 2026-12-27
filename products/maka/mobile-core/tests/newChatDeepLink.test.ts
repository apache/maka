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

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  consumeUnpairedRootLink,
  followNewChatLink,
  followScanLink,
  isPendingDeepLink,
  NEW_CHAT_CONNECT_TIMEOUT_MS,
} from '../app/state/pendingDeepLink.ts';

interface Owner {
  cleanups: Array<() => void>;
  children: Set<Owner>;
  effects: Set<EffectNode>;
  parent: Owner | null;
  disposed: boolean;
}

interface EffectNode {
  fn: () => void;
  sources: Set<Set<EffectNode>>;
  owner: Owner;
  disposed: boolean;
}

function createReactive() {
  let currentEffect: EffectNode | null = null;
  let currentOwner: Owner | null = null;
  const pending = new Set<EffectNode>();

  function disposeOwner(owner: Owner) {
    if (owner.disposed) return;
    owner.disposed = true;
    for (const child of [...owner.children]) disposeOwner(child);
    owner.children.clear();
    for (const eff of [...owner.effects]) {
      eff.disposed = true;
      for (const source of eff.sources) source.delete(eff);
      eff.sources.clear();
      pending.delete(eff);
    }
    owner.effects.clear();
    for (const fn of owner.cleanups.splice(0).reverse()) fn();
    owner.parent?.children.delete(owner);
  }

  function makeOwner(parent: Owner | null): Owner {
    const owner: Owner = {
      cleanups: [],
      children: new Set(),
      effects: new Set(),
      parent,
      disposed: false,
    };
    parent?.children.add(owner);
    return owner;
  }

  function runEffect(node: EffectNode) {
    if (node.disposed || node.owner.disposed) return;
    for (const child of [...node.owner.children]) disposeOwner(child);
    for (const fn of node.owner.cleanups.splice(0).reverse()) fn();
    for (const source of node.sources) source.delete(node);
    node.sources.clear();
    const prevEffect = currentEffect;
    const prevOwner = currentOwner;
    currentEffect = node;
    currentOwner = node.owner;
    try {
      node.fn();
    } finally {
      currentEffect = prevEffect;
      currentOwner = prevOwner;
    }
  }

  function flush() {
    let guard = 0;
    while (pending.size > 0) {
      if (++guard > 100) throw new Error('Reactive flush loop');
      const round = [...pending];
      pending.clear();
      for (const node of round) runEffect(node);
    }
  }

  function signal<T>(initial: T) {
    let value = initial;
    const subs = new Set<EffectNode>();
    const read = () => {
      if (currentEffect && !currentEffect.disposed) {
        subs.add(currentEffect);
        currentEffect.sources.add(subs);
      }
      return value;
    };
    read.set = (next: T) => {
      if (Object.is(value, next)) return;
      value = next;
      for (const sub of subs) {
        if (!sub.disposed && !sub.owner.disposed) pending.add(sub);
      }
      flush();
    };
    return read;
  }

  function effect(fn: () => void) {
    const owner = makeOwner(currentOwner);
    const node: EffectNode = { fn, sources: new Set(), owner, disposed: false };
    owner.effects.add(node);
    runEffect(node);
  }

  function cleanup(fn: () => void) {
    if (currentOwner && !currentOwner.disposed) currentOwner.cleanups.push(fn);
  }

  function untracked<T>(fn: () => T): T {
    const prev = currentEffect;
    currentEffect = null;
    try {
      return fn();
    } finally {
      currentEffect = prev;
    }
  }

  function root(fn: () => void): () => void {
    const owner = makeOwner(null);
    const prev = currentOwner;
    currentOwner = owner;
    try {
      fn();
    } finally {
      currentOwner = prev;
    }
    return () => disposeOwner(owner);
  }

  return { signal, effect, cleanup, untracked, root };
}

function createFakeTimers() {
  let nextId = 1;
  let scheduledCount = 0;
  const timers = new Map<number, { fn: () => void; ms: number }>();
  return {
    setTimer(fn: () => void, ms: number) {
      const id = nextId++;
      scheduledCount++;
      timers.set(id, { fn, ms });
      return id as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimer(handle: ReturnType<typeof setTimeout>) {
      timers.delete(handle as unknown as number);
    },
    fireAll() {
      const entries = [...timers.entries()];
      timers.clear();
      for (const [, entry] of entries) entry.fn();
    },
    get activeCount() {
      return timers.size;
    },
    get scheduledCount() {
      return scheduledCount;
    },
    delays() {
      return [...timers.values()].map((t) => t.ms);
    },
  };
}

function mountDeepLinkHost(
  rx: ReturnType<typeof createReactive>,
  timers: ReturnType<typeof createFakeTimers>,
  deps: {
    link: (() => { target: 'newChat' } | null) & {
      set: (next: { target: 'newChat' } | null) => void;
    };
    connecting: () => boolean;
    unchanged: () => boolean;
    onOpen: () => void;
  },
) {
  return rx.root(() => {
    rx.effect(() => {
      const current = deps.link();
      if (!current) return;
      rx.untracked(() => {
        followNewChatLink({
          link: current,
          currentLink: deps.link,
          clearLink: () => deps.link.set(null),
          isConnecting: deps.connecting,
          unchanged: deps.unchanged,
          open: () => {
            deps.link.set(null);
            deps.onOpen();
          },
          effect: rx.effect,
          cleanup: rx.cleanup,
          untracked: rx.untracked,
          setTimer: timers.setTimer,
          clearTimer: timers.clearTimer,
        });
      });
    });
  });
}

test('newChat opens immediately without scheduling a timer when not connecting', () => {
  const rx = createReactive();
  const timers = createFakeTimers();
  const link = rx.signal<{ target: 'newChat' } | null>(null);
  const connecting = rx.signal(false);
  let opens = 0;

  const dispose = mountDeepLinkHost(rx, timers, {
    link,
    connecting,
    unchanged: () => true,
    onOpen: () => opens++,
  });

  link.set({ target: 'newChat' });
  assert.equal(opens, 1);
  assert.equal(link(), null);
  assert.equal(timers.scheduledCount, 0);
  assert.equal(timers.activeCount, 0);
  dispose();
});

test('reconnect backoff ticks do not reset the wait timer; connecting in time opens and cleans up', () => {
  const rx = createReactive();
  const timers = createFakeTimers();
  const link = rx.signal<{ target: 'newChat' } | null>(null);
  const connecting = rx.signal(true);
  const backoffTick = rx.signal(0);
  let opens = 0;

  const dispose = mountDeepLinkHost(rx, timers, {
    link,
    connecting: () => {
      backoffTick();
      return connecting();
    },
    unchanged: () => true,
    onOpen: () => opens++,
  });

  link.set({ target: 'newChat' });
  assert.equal(opens, 0);
  assert.equal(timers.scheduledCount, 1);
  assert.equal(timers.activeCount, 1);
  assert.deepEqual(timers.delays(), [NEW_CHAT_CONNECT_TIMEOUT_MS]);

  backoffTick.set(1);
  backoffTick.set(2);
  backoffTick.set(3);
  assert.equal(timers.scheduledCount, 1);
  assert.equal(timers.activeCount, 1);
  assert.equal(opens, 0);

  connecting.set(false);
  assert.equal(opens, 1);
  assert.equal(link(), null);
  assert.equal(timers.activeCount, 0);
  dispose();
});

test('pending newChat clears and cancels timer on reactive navigation change', () => {
  const rx = createReactive();
  const timers = createFakeTimers();
  const link = rx.signal<{ target: 'newChat' } | null>(null);
  const connecting = rx.signal(true);
  const activeTab = rx.signal(0);
  let opens = 0;

  const dispose = mountDeepLinkHost(rx, timers, {
    link,
    connecting,
    unchanged: () => activeTab() === 0,
    onOpen: () => opens++,
  });

  link.set({ target: 'newChat' });
  assert.equal(timers.activeCount, 1);

  activeTab.set(1);
  assert.equal(link(), null);
  assert.equal(timers.activeCount, 0);

  connecting.set(false);
  assert.equal(opens, 0);
  dispose();
});

test('pending newChat clears timer when explicitly cleared by handleTabChange or openRunning', () => {
  const rx = createReactive();
  const timers = createFakeTimers();
  const link = rx.signal<{ target: 'newChat' } | null>(null);
  const connecting = rx.signal(true);
  let opens = 0;

  const dispose = mountDeepLinkHost(rx, timers, {
    link,
    connecting,
    unchanged: () => true,
    onOpen: () => opens++,
  });

  link.set({ target: 'newChat' });
  assert.equal(timers.activeCount, 1);

  link.set(null);
  assert.equal(timers.activeCount, 0);

  connecting.set(false);
  assert.equal(opens, 0);
  dispose();
});

test('pending newChat expires on timeout and never opens when host connects later', () => {
  const rx = createReactive();
  const timers = createFakeTimers();
  const link = rx.signal<{ target: 'newChat' } | null>(null);
  const connecting = rx.signal(true);
  let opens = 0;

  const dispose = mountDeepLinkHost(rx, timers, {
    link,
    connecting,
    unchanged: () => true,
    onOpen: () => opens++,
  });

  link.set({ target: 'newChat' });
  assert.equal(timers.activeCount, 1);

  timers.fireAll();
  assert.equal(link(), null);
  assert.equal(opens, 0);
  assert.equal(timers.activeCount, 0);

  connecting.set(false);
  assert.equal(opens, 0);
  dispose();
});

test('disposing owner cleans up timer and ignores stale timeout callbacks', () => {
  const rx = createReactive();
  const link = rx.signal<{ target: 'newChat' } | null>({ target: 'newChat' });
  const connecting = rx.signal(true);
  let staleCallback: (() => void) | undefined;
  let clears = 0;
  let opens = 0;

  const dispose = rx.root(() => {
    rx.effect(() => {
      const current = link();
      if (!current) return;
      rx.untracked(() => {
        followNewChatLink({
          link: current,
          currentLink: link,
          clearLink: () => link.set(null),
          isConnecting: connecting,
          unchanged: () => true,
          open: () => opens++,
          effect: rx.effect,
          cleanup: rx.cleanup,
          untracked: rx.untracked,
          setTimer: (fn) => {
            staleCallback = fn;
            return 1 as unknown as ReturnType<typeof setTimeout>;
          },
          clearTimer: () => {
            clears++;
          },
        });
      });
    });
  });

  assert.equal(typeof staleCallback, 'function');
  dispose();
  assert.equal(clears, 1);

  staleCallback!();
  assert.notEqual(link(), null);
  assert.equal(opens, 0);
});

test('sessions, new chats and mirror restores are cancellable pending links', () => {
  assert.equal(isPendingDeepLink({ target: 'session' }), true);
  assert.equal(isPendingDeepLink({ target: 'newChat' }), true);
  assert.equal(isPendingDeepLink({ target: 'restoreMirror' }), true);
  for (const target of [
    'chats',
    'activity',
    'pending',
    'settings',
    'scan',
    'server',
    'roomInvite',
  ]) {
    assert.equal(isPendingDeepLink({ target }), false);
  }
  assert.equal(isPendingDeepLink(null), false);
  assert.equal(isPendingDeepLink(undefined), false);
});

for (const scanFirst of [true, false]) {
  for (const paired of [true, false]) {
    test(`Scan ${scanFirst ? 'before' : 'after'} bootstrap on ${paired ? 'paired' : 'fresh'} install`, () => {
      const { signal, effect } = createReactive();
      const ready = signal(false);
      const saved = signal(false);
      const link = signal<{ target: string } | null>(null);
      let modal = false;
      effect(() =>
        followScanLink(ready, link, saved, () => {
          modal = true;
        }),
      );

      if (scanFirst) link.set({ target: 'scan' });
      saved.set(paired);
      assert.equal(modal, false);
      ready.set(true);
      if (!scanFirst) link.set({ target: 'scan' });

      assert.equal(modal, paired);
      assert.equal(link()?.target, 'scan');
    });
  }
}

test('Pending prompts for pairing once and cannot replay after pairing', () => {
  let link: { target: string } | null = { target: 'pending' };
  const consume = () =>
    consumeUnpairedRootLink(link, () => {
      link = null;
    });
  assert.equal(consume(), true);
  assert.equal(link, null);
  assert.equal(consume(), false);
});
