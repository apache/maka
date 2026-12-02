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

import { cleanup, effect, host, platform, signal } from 'nsh';
import { Application, currentWindow, isAvailable, Tray } from 'nsh/desktop';
import { appearance } from './appearance';
import { tr } from './locale';

type TrayCommand = 'open' | 'quit' | 'hide';
interface TrayLayout {
  order: TrayCommand[];
  shown: TrayCommand[];
  primary: boolean;
}
const defaultLayout: TrayLayout = {
  order: ['open', 'quit'],
  shown: ['open', 'quit'],
  primary: false,
};

/** The Bootstrap owner outlives replaceable UI contributions. */
export function nativeDesktop() {
  if (!isAvailable || !platform.desktop || platform.idiom === 'terminal') return;
  const main = currentWindow();

  const layout = signal(defaultLayout);
  if (platform.os === 'macos') {
    host.on('menuBar.trayChanged', (value: TrayLayout | null) =>
      layout.set(value ?? defaultLayout),
    );
  }

  main.set({ closeOnPress: false });
  if ((host.params as { startHidden?: boolean }).startHidden === true) {
    main.hide();
  }
  cleanup(main.on('closePress', () => main.hide()));
  cleanup(Application.on('reopen', () => main.focus()));
  cleanup(() => Tray.set(null));
  effect(() => {
    const icon = appearance.trayIcon();
    if (!appearance.trayIconKnown() || icon === 'none') {
      Tray.set(null);
      return;
    }
    const { order, shown, primary } = layout();
    const commands = {
      open: { label: tr('Open Maka'), onSelect: () => main.focus() },
      hide: { label: tr('Hide {label}', { label: 'Maka' }), onSelect: () => main.hide() },
      quit: { label: tr('Quit Maka'), onSelect: () => host.post('terminal.exit') },
    };
    Tray.set({
      icon: `asset:/maka/tray-${icon}.svg`,
      tooltip: 'Maka',
      ...(primary ? {} : { onClick: () => main.focus() }),
      menu: order
        .filter((id) => shown.includes(id))
        .flatMap((id, index) =>
          id === 'quit' && index > 0
            ? [{ type: 'separator' as const }, commands[id]]
            : [commands[id]],
        ),
    });
  });
}
