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
  keyboardFrame,
  mount,
  platform,
  reduceMotion,
  safeArea,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type JSX,
} from 'nsh';

import { initializeAppearance } from '../workbench/app/appearance';
import { PANEL_INSET } from '../workbench/app/chrome';
import { initializeComposerToolbar } from '../workbench/app/composerToolbar';
import { Icon } from '../workbench/app/Icon';
import { currentLocale, resolveUiLocale, tr } from '../workbench/app/locale';
import {
  installWorkbenchLocaleCatalog,
  reloadWorkbenchLocale,
} from '../workbench/app/localeCatalog';
import { createPlugins } from '../workbench/app/plugins/registry';
import { PluginInstances, renderContribution } from '../workbench/app/plugins/RuntimeView';
import {
  initializeSidebarPreferences,
  sidebarPreferences,
} from '../workbench/app/sidebarPreferences';
import {
  ActionButton,
  Button,
  C,
  captionTextStyle,
  fontSizes,
  fontWeights,
  lineWidth,
  motion,
  quietFocusStyle,
  radius,
  stateLayer,
} from '../workbench/app/ui';
import { installWebWorkbenchModules } from './src/webCatalog';
import {
  getBrowserHash,
  getBrowserLocale,
  getServerOrigin,
  onBrowserEvent,
  replaceBrowserHash,
} from './src/webBridge';
import { webHostRuntime } from './src/webHost';
import { ConfigView } from './src/views/ConfigView';
import { FleetView } from './src/views/FleetView';
import { SignInView } from './src/views/SignInView';
import { StorageView } from './src/views/StorageView';

function WorkbenchSurface() {
  const plugins = createPlugins();
  const account = webHostRuntime.whoami()!;
  const ready = signal(false);
  const key = JSON.stringify([account.serverUrl, account.peerId ?? account.role]);
  void Promise.all([sidebarPreferences.layout.load(key), sidebarPreferences.stage.load(key)]).then(
    () => ready.set(true),
  );
  return (
    <View style={{ flex: 1, minHeight: 0 }}>
      <PluginInstances plugins={plugins} />
      <Each
        of={ready() && plugins.rootContribution() ? [plugins.rootContribution()!] : []}
        key={(item) => item.key}
      >
        {(item) => renderContribution(plugins, item(), { sessionId: null })}
      </Each>
    </View>
  );
}

type ConsoleSection = 'fleet' | 'config' | 'storage';
type AppSurface = 'chat' | ConsoleSection;

const COMPACT_BREAKPOINT = 768;
const TOUCH_CONSOLE_ACTION_STYLE =
  platform.idiom === 'phone' || platform.idiom === 'pad'
    ? { minHeight: 36, height: 36, paddingVertical: 0 }
    : undefined;

function ConsoleSidebarRow(props: {
  icon: Parameters<typeof Icon>[0]['name'];
  label: string;
  selected?: boolean;
  onPress(): void;
}) {
  return (
    <Button
      accessibilityLabel={props.label}
      selected={props.selected}
      onPress={props.onPress}
      style={{
        height: 32,
        paddingHorizontal: 8,
        borderRadius: radius(8),
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'flex-start',
        gap: 8,
        backgroundColor: 'transparent',
        ...(props.selected ? { backgroundColor: stateLayer('selected') } : {}),
      }}
      hoverStyle={{ backgroundColor: stateLayer(props.selected ? 'selected' : 'quiet') }}
      activeStyle={{ backgroundColor: stateLayer('press') }}
      focusStyle={quietFocusStyle()}
    >
      <Icon
        name={props.icon}
        size={16}
        color={props.selected ? C.text : C.secondary}
        filled={props.selected}
      />
      <Text
        style={[
          {
            fontSize: fontSizes.body,
            lineHeight: 20,
            fontWeight: props.selected ? fontWeights.medium : fontWeights.regular,
            color: props.selected ? C.text : C.secondary,
            flex: 1,
            minWidth: 0,
          },
          { numberOfLines: 1 },
        ]}
      >
        {props.label}
      </Text>
    </Button>
  );
}

function parseHashFragment(rawHash: string): {
  surface: AppSurface;
  token?: string;
  invite?: string;
  hadSensitiveParams: boolean;
} {
  const hash = rawHash.replace(/^#/, '');
  if (!hash) return { surface: 'chat', hadSensitiveParams: false };

  const params = new URLSearchParams(hash);
  const token = params.get('token')?.trim() || undefined;
  const invite = params.get('invite')?.trim() || undefined;
  const hadSensitiveParams = Boolean(token || invite);
  const lower = hash.toLowerCase();

  let surface: AppSurface = 'chat';
  if (lower === 'fleet' || lower.startsWith('fleet?') || params.get('view') === 'fleet') {
    surface = 'fleet';
  } else if (lower === 'config' || lower.startsWith('config?') || params.get('view') === 'config') {
    surface = 'config';
  } else if (
    lower === 'storage' ||
    lower.startsWith('storage?') ||
    params.get('view') === 'storage'
  ) {
    surface = 'storage';
  }
  return { surface, token, invite, hadSensitiveParams };
}

function cleanHashForSurface(surface: AppSurface): string {
  return surface === 'chat' ? '' : `#${surface}`;
}

/** Lightweight cross-fade on top-level view switches; silent on initial mount. */
function SurfaceCrossFade(props: { surfaceKey(): string; children: JSX.Element }) {
  const opacity = createAnimatedValue(1);
  let lastKey = untracked(props.surfaceKey);
  effect(() => {
    const next = props.surfaceKey();
    if (next === lastKey) return;
    lastKey = next;
    if (reduceMotion()) {
      opacity.stop();
      opacity.set(1);
      return;
    }
    opacity.stop();
    opacity.set(0.35);
    void opacity.timing(1, {
      duration: motion.indicatorIn,
      easing: Easing.bezier(...motion.easeCurve),
    });
  });
  cleanup(() => opacity.stop());
  return <View style={{ flex: 1, minHeight: 0, opacity }}>{props.children}</View>;
}

export default function App() {
  installWebWorkbenchModules();
  void initializeAppearance();
  initializeComposerToolbar();
  initializeSidebarPreferences();

  const ready = signal(false);
  const surface = signal<AppSurface>('chat');
  const initialInvite = signal('');
  const authError = signal('');
  const viewportWidth = signal(1280);

  let alive = true;
  const isCompact = () => viewportWidth() < COMPACT_BREAKPOINT;

  const isAdmin = () => webHostRuntime.whoami()?.role === 'admin';
  const signedIn = () => webHostRuntime.whoami() !== null;

  const navigate = (next: AppSurface) => {
    const resolved: AppSurface =
      (next === 'config' || next === 'storage') && !isAdmin() ? 'fleet' : next;
    surface.set(resolved);
    void replaceBrowserHash(cleanHashForSurface(resolved));
  };

  webHostRuntime.setServerConsoleOpener((section) => {
    navigate(section ?? 'fleet');
  });
  cleanup(() => {
    alive = false;
    webHostRuntime.setServerConsoleOpener(null);
  });

  const consumeHash = async (rawHash: string) => {
    const parsed = parseHashFragment(rawHash);
    // Scrub sensitive credentials (#token= / #invite=) from URL and history BEFORE auth.
    if (parsed.hadSensitiveParams) {
      await replaceBrowserHash(cleanHashForSurface(parsed.surface));
    }
    if (parsed.invite) {
      initialInvite.set(parsed.invite);
    }
    if (parsed.token) {
      try {
        await webHostRuntime.signIn(parsed.token, false);
        if (!alive) return;
        authError.set('');
      } catch (cause) {
        if (!alive) return;
        authError.set(
          cause instanceof Error ? cause.message : tr('Invalid token or unauthorized.'),
        );
      }
    }
    if (!alive) return;
    if (signedIn()) {
      navigate(parsed.surface);
    }
  };

  void (async () => {
    const [origin, browserLocale] = await Promise.all([getServerOrigin(), getBrowserLocale()]);
    const locale = resolveUiLocale(browserLocale);
    let localeLoaded = true;
    const localeLoad = reloadWorkbenchLocale(locale).catch((reason: unknown) => {
      console.error(`Could not load locale catalog ${locale}:`, reason);
      localeLoaded = false;
    });
    await Promise.all([webHostRuntime.initialize(origin, browserLocale), localeLoad]);
    if (!alive) return;
    currentLocale.set(localeLoaded ? locale : 'en');
    installWorkbenchLocaleCatalog();
    const hash = await getBrowserHash();
    await consumeHash(hash);
    if (alive) ready.set(true);
  })();

  const unsubHash = onBrowserEvent('hashChanged', (payload) => {
    const nextHash =
      payload && typeof payload === 'object' && 'hash' in payload
        ? String((payload as { hash?: unknown }).hash ?? '')
        : '';
    void consumeHash(nextHash);
  });
  cleanup(unsubHash);

  const openComputer = (rootId: string) => {
    webHostRuntime.selectComputer(rootId);
    navigate('chat');
  };

  const handleSignOut = () => {
    void webHostRuntime
      .signOut()
      .then(() => {
        if (!alive) return;
        authError.set('');
        surface.set('chat');
        void replaceBrowserHash('');
      })
      .catch((cause) => {
        if (!alive) return;
        authError.set(cause instanceof Error ? cause.message : String(cause));
      });
  };

  const consoleSections = (): {
    id: ConsoleSection;
    label: string;
    icon: 'globe' | 'settings' | 'archive';
  }[] => {
    const list: { id: ConsoleSection; label: string; icon: 'globe' | 'settings' | 'archive' }[] = [
      { id: 'fleet', label: tr('Fleet'), icon: 'globe' },
    ];
    if (isAdmin()) {
      list.push(
        { id: 'config', label: tr('Shared config'), icon: 'settings' },
        { id: 'storage', label: tr('Storage'), icon: 'archive' },
      );
    }
    return list;
  };

  const currentConsoleTitle = () => {
    const current = surface();
    if (current === 'config') return tr('Shared config');
    if (current === 'storage') return tr('Storage');
    return tr('Fleet');
  };

  const onlineHostCount = () =>
    (webHostRuntime.directory()?.hosts ?? []).filter((h) => h.online && h.revokedAtMs === null)
      .length;

  const accountCaption = () => {
    const role = webHostRuntime.whoami()?.role ?? '';
    const roleLabel =
      role === 'admin' ? tr('Admin') : role === 'control' ? tr('Control') : tr('Device');
    return `${roleLabel} · ${onlineHostCount()} ${tr('Online')}`;
  };

  return (
    <View
      onLayout={({ bounds }) => {
        if (bounds.size.width > 0) viewportWidth.set(bounds.size.width);
      }}
      style={{ flex: 1, minHeight: 0, backgroundColor: C.chrome }}
    >
      <If
        when={ready()}
        else={
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
            <Text style={{ fontSize: fontSizes.body, color: C.muted }}>{tr('Connecting…')}</Text>
          </View>
        }
      >
        <If
          when={signedIn()}
          else={
            <SignInView
              initialInvite={initialInvite()}
              initialError={authError()}
              onSignedIn={() => {
                authError.set('');
                navigate('chat');
              }}
            />
          }
        >
          <View style={{ flex: 1, minHeight: 0 }}>
            <If when={authError().length > 0}>
              <View
                style={{
                  flexShrink: 0,
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 12,
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                  backgroundColor: C.surface,
                  borderBottomWidth: lineWidth(),
                  borderBottomColor: C.line,
                }}
              >
                <Text style={{ flex: 1, fontSize: fontSizes.caption, color: C.danger }}>
                  {authError()}
                </Text>
                <Button
                  surface="subtle"
                  accessibilityLabel={tr('Dismiss')}
                  onPress={() => authError.set('')}
                  style={{
                    height: 24,
                    paddingHorizontal: 8,
                    borderRadius: radius(6),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Text style={{ fontSize: fontSizes.caption, color: C.secondary }}>
                    {tr('Dismiss')}
                  </Text>
                </Button>
              </View>
            </If>
            {/* Chat mode: 100% native Maka Workbench with zero extra outer top or bottom bars. */}
            <SurfaceCrossFade surfaceKey={() => `${surface()}:${webHostRuntime.authRevision()}`}>
              <If
                when={surface() === 'chat'}
                else={
                  /* Server Console: mirrors ModelSettings.tsx inverted-L two-column shell. */
                  <View
                    style={{
                      flex: 1,
                      minHeight: 0,
                      flexDirection: isCompact() ? 'column' : 'row',
                      backgroundColor: C.chrome,
                      paddingTop: safeArea().top,
                      paddingLeft: safeArea().left,
                      paddingRight: safeArea().right,
                      paddingBottom: Math.max(safeArea().bottom, keyboardFrame().height),
                    }}
                  >
                    <If
                      when={!isCompact()}
                      else={
                        <View
                          style={{
                            flexShrink: 0,
                            backgroundColor: C.chrome,
                            paddingHorizontal: 12,
                            paddingTop: 8,
                            paddingBottom: 8,
                            gap: 8,
                          }}
                        >
                          <View
                            style={{
                              flexDirection: 'row',
                              alignItems: 'center',
                              justifyContent: 'space-between',
                              gap: 8,
                            }}
                          >
                            <Button
                              surface="subtle"
                              accessibilityLabel={tr('Back to app')}
                              onPress={() => navigate('chat')}
                              style={{
                                height: 32,
                                paddingHorizontal: 8,
                                borderRadius: radius(8),
                                flexDirection: 'row',
                                alignItems: 'center',
                                gap: 6,
                              }}
                            >
                              <Icon name="back" size={16} color={C.secondary} />
                              <Text
                                style={{
                                  fontSize: fontSizes.body,
                                  lineHeight: 20,
                                  fontWeight: fontWeights.regular,
                                  color: C.text,
                                }}
                              >
                                {tr('Back to app')}
                              </Text>
                            </Button>
                            <ActionButton
                              label={tr('Sign out')}
                              tone="quiet"
                              onPress={handleSignOut}
                              style={TOUCH_CONSOLE_ACTION_STYLE}
                            />
                          </View>
                          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
                            <Each of={consoleSections()} key={(item) => item.id}>
                              {(item) => (
                                <ActionButton
                                  label={item().label}
                                  selected={surface() === item().id}
                                  tone={surface() === item().id ? undefined : 'quiet'}
                                  onPress={() => navigate(item().id)}
                                  style={TOUCH_CONSOLE_ACTION_STYLE}
                                />
                              )}
                            </Each>
                          </View>
                        </View>
                      }
                    >
                      <View
                        style={{
                          width: 224,
                          flexShrink: 0,
                          backgroundColor: C.chrome,
                          paddingTop: 12,
                          paddingBottom: 12,
                          paddingHorizontal: 12,
                          gap: 8,
                        }}
                      >
                        <ConsoleSidebarRow
                          icon="back"
                          label={tr('Back to app')}
                          onPress={() => navigate('chat')}
                        />
                        <Scroll
                          style={{ flex: 1, minHeight: 0 }}
                          contentStyle={{ gap: 2, paddingTop: 4 }}
                        >
                          <Each of={consoleSections()} key={(item) => item.id}>
                            {(item) => (
                              <ConsoleSidebarRow
                                icon={item().icon}
                                label={item().label}
                                selected={surface() === item().id}
                                onPress={() => navigate(item().id)}
                              />
                            )}
                          </Each>
                        </Scroll>
                        <View style={{ gap: 6, paddingTop: 8 }}>
                          <Text
                            style={[
                              { ...captionTextStyle, color: C.muted, paddingHorizontal: 8 },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            {accountCaption()}
                          </Text>
                          <ConsoleSidebarRow
                            icon="close"
                            label={tr('Sign out')}
                            onPress={handleSignOut}
                          />
                        </View>
                      </View>
                    </If>

                    <View
                      style={{
                        flex: 1,
                        minWidth: 0,
                        minHeight: 0,
                        margin: PANEL_INSET,
                        marginLeft: isCompact() ? PANEL_INSET : 0,
                        marginTop: isCompact() ? 0 : PANEL_INSET,
                        backgroundColor: C.panel,
                        borderRadius: radius(12),
                        borderWidth: lineWidth(),
                        borderColor: C.lineSoft,
                        overflow: 'hidden',
                      }}
                    >
                      <View
                        style={{
                          width: '100%',
                          maxWidth: 728,
                          alignSelf: 'center',
                          paddingHorizontal: 24,
                          paddingTop: 20,
                          paddingBottom: 8,
                        }}
                      >
                        <Text
                          style={{
                            fontSize: fontSizes.title,
                            lineHeight: 24,
                            fontWeight: fontWeights.semibold,
                            color: C.text,
                          }}
                        >
                          {currentConsoleTitle()}
                        </Text>
                      </View>
                      <If when={surface() === 'fleet'}>
                        <FleetView onOpenComputer={openComputer} />
                      </If>
                      <If when={surface() === 'config' && isAdmin()}>
                        <ConfigView />
                      </If>
                      <If when={surface() === 'storage' && isAdmin()}>
                        <StorageView />
                      </If>
                    </View>
                  </View>
                }
              >
                <View style={{ flex: 1, minHeight: 0 }}>
                  <Each of={[webHostRuntime.authRevision()]} key={(rev) => rev}>
                    {() => <WorkbenchSurface />}
                  </Each>
                </View>
              </If>
            </SurfaceCrossFade>
          </View>
        </If>
      </If>
    </View>
  );
}

mount(App);
