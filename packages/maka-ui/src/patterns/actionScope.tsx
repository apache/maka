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
  cleanup,
  context,
  effect,
  signal,
  untracked,
  View,
  type JSX,
  type Signal,
  type ViewStyle,
} from 'nsh';
import { Button } from '../components/Button.tsx';
import {
  createPrimaryCtaTracker,
  resolvePatternActions,
  type PrimaryCtaTracker,
  type SinglePrimaryCtaPolicy,
  type SinglePrimaryCtaViolation,
  type TaskAction,
} from './logic.ts';
import { toControlSurface, type PatternSurface } from './recipes.ts';

export type TaskPatternPolicy = {
  readonly primaryCtaPolicy: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
};

type ScopeEntry = {
  readonly tracker: PrimaryCtaTracker;
  readonly ownerVersion: Signal<number>;
};

const PolicyContext = context<TaskPatternPolicy>({
  primaryCtaPolicy: 'demote',
});

const ScopeContext = context<ScopeEntry | null>(null);

let nextRegionId = 0;

/**
 * Configures the Single Primary CTA enforcement policy for descendant Task Pattern containers.
 * Set `primaryCtaPolicy="throw"` in tests or dev harnesses to fail fast on duplicate primary CTAs.
 * Evaluates `children` lazily inside the NSH context provider.
 */
export function TaskPatternPolicyProvider(props: {
  primaryCtaPolicy: SinglePrimaryCtaPolicy;
  onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  children: JSX.Element;
}): JSX.Element {
  const Provider = PolicyContext.Provider;
  const value: TaskPatternPolicy = {
    primaryCtaPolicy: props.primaryCtaPolicy,
    onPrimaryCtaViolation: props.onPrimaryCtaViolation,
  };
  return <Provider value={value}>{props.children}</Provider>;
}

/** Returns the active inherited Task Pattern enforcement policy. */
export function useTaskPatternPolicy(): TaskPatternPolicy {
  return PolicyContext();
}

/**
 * Establishes a Task Pattern container scope that enforces the Single Primary CTA invariant
 * across all action regions inside the container (never defensively inside `Button` itself).
 * Evaluates `children` lazily inside the NSH context provider.
 */
export function TaskPatternScope(props: {
  pattern: string;
  primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  children: JSX.Element;
}): JSX.Element {
  const inherited = PolicyContext();
  const policy = props.primaryCtaPolicy ?? inherited.primaryCtaPolicy;
  const ownerVersion = signal(0);
  const tracker = createPrimaryCtaTracker({
    pattern: props.pattern,
    policy,
    onViolation: (violation) => {
      props.onPrimaryCtaViolation?.(violation);
      inherited.onPrimaryCtaViolation?.(violation);
    },
    onOwnerChange: () => {
      ownerVersion.set(untracked(ownerVersion) + 1);
    },
  });
  const Provider = ScopeContext.Provider;
  return <Provider value={{ tracker, ownerVersion }}>{props.children}</Provider>;
}

/** Returns the active container-scoped Single Primary CTA tracker, if mounted inside a pattern. */
export function useTaskPatternScope(): PrimaryCtaTracker | null {
  return ScopeContext()?.tracker ?? null;
}

export type PatternActionBarProps = {
  readonly actions: readonly TaskAction[];
  readonly pattern?: string;
  readonly surface?: PatternSurface;
  /** Optional opaque backing fill (e.g. tinted status card) forwarded to descendant buttons. */
  readonly backdrop?: string;
  readonly align?: 'start' | 'end' | 'between';
  readonly primaryCtaPolicy?: SinglePrimaryCtaPolicy;
  readonly onPrimaryCtaViolation?: (violation: SinglePrimaryCtaViolation) => void;
  readonly testID?: string;
  readonly style?: ViewStyle;
};

/**
 * Task-container action bar enforcing the Single Primary CTA invariant (at most one
 * `emphasis="primary"` button across the entire enclosing `TaskPatternScope`).
 */
export function PatternActionBar(props: PatternActionBarProps): JSX.Element {
  const scopeEntry = ScopeContext();
  const scope = scopeEntry?.tracker ?? null;
  const inheritedPolicy = PolicyContext();
  const regionId = `pattern-region-${++nextRegionId}`;
  const controlSurface = () => toControlSurface(props.surface ?? 'panel');

  effect(() => {
    if (props.actions.length === 0) {
      scope?.release(regionId);
    }
  });

  cleanup(() => {
    scope?.release(regionId);
  });

  const resolvedActions = (): readonly TaskAction[] => {
    // Subscribe to primary owner changes so sibling PatternActionBars recompute reactively
    // when another bar mounts, unmounts, or drops its primary action.
    scopeEntry?.ownerVersion();

    const patternName = props.pattern ?? scope?.pattern ?? 'TaskPattern';
    const policy = props.primaryCtaPolicy ?? scope?.policy ?? inheritedPolicy.primaryCtaPolicy;
    const existingOwner = scope?.owner() ?? null;
    const ownedElsewhere = existingOwner !== null && existingOwner.slotId !== regionId;

    const firstPass = resolvePatternActions(props.actions, {
      pattern: patternName,
      policy,
      hasExistingPrimary: ownedElsewhere,
      existingPrimaryLabel: existingOwner?.label,
      onViolation: (violation) => {
        untracked(() => {
          props.onPrimaryCtaViolation?.(violation);
          if (scope) {
            scope.reportViolation(violation, policy);
          } else {
            inheritedPolicy.onPrimaryCtaViolation?.(violation);
          }
        });
      },
    });

    const primaryInRegion = firstPass.find((item) => item.emphasis === 'primary');
    if (scope) {
      if (primaryInRegion && !ownedElsewhere) {
        scope.claim(regionId, primaryInRegion.label, 'primary', policy);
      } else if (!ownedElsewhere) {
        scope.release(regionId);
      }
    }

    return firstPass;
  };

  const justifyContent = () => {
    if (props.align === 'start') return 'flex-start';
    if (props.align === 'between') return 'space-between';
    return 'flex-end';
  };

  return (
    <If when={props.actions.length > 0}>
      <View
        testID={props.testID}
        role="toolbar"
        style={[
          {
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: justifyContent(),
            flexWrap: 'wrap',
            gap: 8,
          },
          props.style,
        ]}
      >
        <Each of={resolvedActions()} key={(item, index) => item.id ?? `${item.label}:${index}`}>
          {(item) => (
            <Button
              testID={item().testID}
              label={item().label}
              emphasis={item().emphasis ?? 'default'}
              tone={item().tone ?? 'neutral'}
              size={item().size ?? 'md'}
              surface={controlSurface()}
              backdrop={props.backdrop}
              icon={item().icon}
              trailingIcon={item().trailingIcon}
              disabled={item().disabled}
              loading={item().loading}
              autoFocus={item().autoFocus}
              tooltip={item().tooltip}
              accessibilityLabel={item().accessibilityLabel}
              onPress={item().onPress}
            />
          )}
        </Each>
      </View>
    </If>
  );
}
