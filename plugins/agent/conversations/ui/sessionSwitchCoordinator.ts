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

export interface SessionSwitchCoordinatorOptions {
  readonly onActiveChange?: (active: boolean) => void;
  readonly onPreempt?: () => void;
}

export interface SessionSwitchCoordinator {
  active(): boolean;
  sequence(): number;
  targetId(): string | null;
  run<T>(task: (current: () => boolean) => Promise<T>): Promise<T>;
  runTarget<T>(targetId: string, task: (current: () => boolean) => Promise<T>): Promise<T>;
}

export function createSessionSwitchCoordinator(
  options: SessionSwitchCoordinatorOptions = {},
): SessionSwitchCoordinator {
  let latestSequence = 0;
  let activeCount = 0;
  let activeTarget: { sequence: number; id: string } | null = null;

  const clearTarget = (sequence: number) => {
    if (activeTarget?.sequence === sequence) activeTarget = null;
  };

  const runWithTarget = <T>(
    targetId: string | null,
    task: (current: () => boolean) => Promise<T>,
  ): Promise<T> => {
    const sequence = ++latestSequence;
    activeTarget = targetId === null ? null : { sequence, id: targetId };
    options.onPreempt?.();
    const wasActive = activeCount > 0;
    activeCount += 1;
    if (!wasActive) options.onActiveChange?.(true);
    const current = () => latestSequence === sequence;
    return (async () => {
      try {
        return await task(current);
      } finally {
        clearTarget(sequence);
        activeCount = Math.max(0, activeCount - 1);
        if (activeCount === 0) options.onActiveChange?.(false);
      }
    })();
  };

  return {
    active: () => activeCount > 0,
    sequence: () => latestSequence,
    targetId: () => activeTarget?.id ?? null,
    run: (task) => runWithTarget(null, task),
    runTarget: (targetId, task) => runWithTarget(targetId, task),
  };
}
