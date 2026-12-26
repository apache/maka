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
  createAnimatedValue,
  Easing,
  effect,
  lifecycle,
  reduceMotion,
  signal,
  Text,
  token,
  untracked,
  View,
} from 'nsh';
import { STREAM_TOKENS } from '../../../../workbench/app/streamPacing';
import {
  createPredictionController,
  predictionTrigger,
} from '../../../../../../packages/plugin-sdk/src/message-prediction';
import type { ComposerPrediction } from '../../../../../../packages/plugin-sdk/src/composer-view';
import { hostQuery } from '../../bridge';
import { tr } from '../../locale';
import type { createConversationController } from '../../state/chat';
import { activeHostInfo } from '../../state/hostPool';
import { type } from '../../theme/tokens';
import { Button, glassSurfaceStyle, Icon } from '../../ui';

export function PredictionRow(props: {
  rootId: string;
  sessionId: string;
  ctrl: ReturnType<typeof createConversationController>;
  active: boolean;
  occupied: boolean;
  onVisible?: (visible: boolean) => void;
  insert(text: string): void;
}) {
  const { rootId, sessionId, ctrl } = props;
  const generation = () => activeHostInfo(rootId)?.generation;
  const suggestion = signal<ReturnType<ComposerPrediction['current']>>(null);
  const prediction = createPredictionController({
    sessionId,
    preferences: () => hostQuery('settings', 'assistantPreferences', {}, rootId, generation()),
    generate: ctrl.generatePrediction,
    changed: suggestion.set,
    report: (cause) => console.warn('Message prediction failed:', cause),
  });
  cleanup(prediction.dispose);
  const eligible = () => {
    const obs = ctrl.predictionObservation();
    const queue = ctrl.queue();
    return (
      props.active &&
      lifecycle() === 'active' &&
      !!obs &&
      !ctrl.loading() &&
      !ctrl.error() &&
      !obs.run &&
      !obs.session.archived &&
      !obs.session.parentSessionId &&
      !!queue &&
      !queue.entries.some((entry) => entry.kind !== 'held') &&
      !ctrl.sending() &&
      !ctrl.runControlBusy() &&
      !ctrl.selectingModel()
    );
  };
  let priorTurn: string | null = null;
  effect(() => {
    const obs = ctrl.observation();
    const turn = obs?.lastCompletedTurnId ?? null;
    const run = obs?.run?.turnId ?? null;
    const trigger = predictionTrigger({
      completedTurnId: turn,
      activeTurnId: run,
      previousActiveTurnId: priorTurn,
      completedEventTurnId: ctrl.completedEventTurn(),
    });
    if (obs) priorTurn = run;
    const key = JSON.stringify([generation(), ctrl.selectedBackend()]);
    const active = eligible();
    const composer = props.occupied ? 'occupied' : 'empty';
    untracked(() => {
      const source = turn !== null && ctrl.predictionDismissed(turn) ? null : turn;
      prediction.source(source, trigger, key);
      prediction.eligible(active, composer);
    });
  });
  const current = () => {
    const value = suggestion();
    return value &&
      eligible() &&
      !props.occupied &&
      ctrl.predictionObservation()?.lastCompletedTurnId === value.sourceTurnId &&
      !ctrl.predictionDismissed(value.sourceTurnId)
      ? value
      : null;
  };
  if (props.onVisible) {
    effect(() => props.onVisible?.(!!current()));
    cleanup(() => props.onVisible?.(false));
  }
  return (
    <If when={current()}>
      {(shown) => {
        const value = shown();
        const choose = (insert: boolean) => {
          if (current() !== value) return;
          ctrl.dismissPrediction(value.sourceTurnId);
          prediction.presentation.dismiss(value.sourceTurnId);
          if (insert) props.insert(value.text);
        };
        const riseProgress = createAnimatedValue(reduceMotion() ? 1 : 0);
        if (!reduceMotion()) {
          void riseProgress.timing(1, {
            duration: STREAM_TOKENS.rise.durationMs,
            easing: Easing.bezier(0, 0, 0.2, 1),
          });
        }
        cleanup(() => riseProgress.stop());
        return (
          <View
            style={{
              ...glassSurfaceStyle(18),
              flexDirection: 'row',
              alignItems: 'center',
              marginBottom: 6,
              opacity: riseProgress,
              transform: [
                {
                  translateY: riseProgress.interpolate({
                    inputRange: [0, 1],
                    outputRange: [2, 0],
                  }),
                },
              ],
            }}
          >
            <Button
              testID="chat-use-prediction"
              accessibilityLabel={tr('Use draft: {text}', { text: value.text })}
              onPress={() => choose(true)}
              activeStyle={{
                backgroundColor: token('glass-action-pressed-bg'),
              }}
              style={{
                flex: 1,
                minHeight: 44,
                flexDirection: 'row',
                alignItems: 'center',
                paddingHorizontal: 12,
                gap: 8,
              }}
            >
              <Icon name="compose" size={16} color={token('glass-muted')} />
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: token('glass-foreground'),
                  flex: 1,
                  numberOfLines: 2,
                }}
              >
                {value.text}
              </Text>
            </Button>
            <Button
              accessibilityLabel={tr('Dismiss')}
              onPress={() => choose(false)}
              activeStyle={{
                backgroundColor: token('glass-action-pressed-bg'),
              }}
              style={{
                width: 44,
                minHeight: 44,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="close" size={16} color={token('glass-muted')} />
            </Button>
          </View>
        );
      }}
    </If>
  );
}
