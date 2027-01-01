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

import { cleanup, inputAction, signal, Text } from 'nsh';
import {
  Button,
  resolveFocusRingStyle,
  resolveHeaderControlStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  useResolvedTheme,
} from '@maka-agent/ui';
import { tr } from './locale';
import { Icon } from './Icon';
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsButton } from './SettingsPage';
import { errorText, renderText } from './text';

/**
 * Starts the Baka over, on purpose: it archives the current Baka and opens an empty new one.
 * It is not how a Baka gets newer tools; those are derived whenever work is admitted.
 * It asks first because the new Baka starts without the old one's checklist and schedule.
 */
export function BakaRestart(props: { restart(): Promise<void> }) {
  const theme = () => useResolvedTheme();
  const asking = signal(false);
  const iconColor = () => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    return resolveReadableToneAcross(
      t.colors.secondary,
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  return (
    <>
      <Button
        emphasis="quiet"
        accessibilityLabel={tr('Start Baka over')}
        tooltip={tr('Start Baka over')}
        onPress={inputAction(() => asking.set(true), null)}
        style={{
          ...resolveHeaderControlStyle(theme()),
          ...(theme().terminal ? {} : { width: 28, paddingHorizontal: 0 }),
          alignItems: 'center',
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Icon name="refresh" color={iconColor()} />
      </Button>
      <BakaRestartDialog open={asking()} close={() => asking.set(false)} restart={props.restart} />
    </>
  );
}

export function BakaRestartDialog(props: {
  open: boolean;
  close(): void;
  restart(): Promise<void>;
}) {
  const theme = () => useResolvedTheme();
  const pending = signal(false);
  const error = signal<unknown>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const confirm = async () => {
    if (pending()) return;
    pending.set(true);
    error.set(null);
    try {
      await props.restart();
      if (alive) props.close();
    } catch (reason) {
      if (alive) error.set(reason);
    } finally {
      if (alive) pending.set(false);
    }
  };
  const cancel = () => {
    if (pending()) return;
    props.close();
    error.set(null);
  };
  return (
    <ModalDialog open={props.open} size="alert" onCancel={cancel}>
      <DialogHeader
        title={tr('Start Baka over?')}
        detail={tr(
          'This opens a new Baka. The current Baka and its sub-conversations are archived. Its checklist and scheduled tasks are not carried over.',
        )}
      />
      <If when={error() !== null}>
        <Text
          style={[
            {
              color: resolveReadableToneForeground(
                theme().colors.danger,
                theme().surfaces.sheet.background,
                theme(),
              ),
            },
            { userSelect: 'text' },
          ]}
        >
          {renderText(errorText(error(), 'Could not restart Baka.'))}
        </Text>
      </If>
      <DialogFooter>
        <SettingsButton
          label={tr('Cancel')}
          tone="quiet"
          autoFocus
          disabled={pending()}
          onPress={cancel}
        />
        <SettingsButton
          label={pending() ? tr('Starting over…') : tr('Start over')}
          accessibilityLabel={tr('Start over')}
          tone="danger"
          disabled={pending()}
          onPress={() => void confirm()}
        />
      </DialogFooter>
    </ModalDialog>
  );
}
