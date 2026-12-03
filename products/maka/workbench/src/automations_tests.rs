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

use nsh_core::{
    Size,
    element::Instance,
    platform::{Environment, Idiom, Os},
    prelude::px,
};
use nsh_testing::Headless;
use std::path::{Path, PathBuf};

#[nsh_core::element::class]
struct AutomationsHost;
#[nsh_core::element::class]
impl AutomationsHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "maka-{prefix}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start_entry(entry: &Path, width: f32, height: f32) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(AutomationsHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: entry.canonicalize().unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(width), px(height)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    Headless::start(config).unwrap()
}

fn start(width: f32, height: f32) -> Headless {
    start_entry(Path::new("tests/fixtures/automations.tsx"), width, height)
}

#[test]
fn automations_workspace_renders_master_detail_triggers_run_now_clears_finished_and_creates_with_steering()
 {
    let mut app = start(1100.0, 760.0);

    // Master-detail shows list, uncapped session badge (52), and selected detail with exactly 1 get RPC (no refetch loop).
    app.wait_for("text:Daily PR digest").unwrap();
    app.wait_for("text:Delivered summary to Core Refactor")
        .unwrap();
    app.wait_for("text:52").unwrap();
    app.wait_for("text:get-calls:1").unwrap();
    app.press("role:button[Run now]").unwrap();
    app.wait_for("text:trigger_now:t-active").unwrap();
    assert!(
        app.wait_for("text:get-calls:1").is_ok(),
        "detail get must stay at 1 call for unchanged revision"
    );

    // Finished tab shows one-click Clear finished with inline confirmation.
    app.press("role:tab[Finished]").unwrap();
    app.wait_for("text:2 finished").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:Delete 2 finished automations?").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:clear_finished:2").unwrap();
    app.wait_for("text:No finished automations").unwrap();

    // Opening editor from session-main must still load catalog sessions so Release Pipeline is selectable.
    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.wait_for("role:button[Core Refactor]").unwrap();
    app.wait_for("role:button[Release Pipeline]").unwrap();
    app.press("role:button[Release Pipeline]").unwrap();

    // Script test uses dedicated mutation control('testScheduleScript') and invalidates stale output when source changes.
    app.press("role:tab[Script condition]").unwrap();
    app.type_text("label:Script condition", "console.log(true);")
        .unwrap();
    app.press("role:button[Test script]").unwrap();
    app.wait_for("text:control:testScheduleScript:session-release")
        .unwrap();
    app.wait_for("text:Matched (true) — will trigger").unwrap();
    app.wait_for("text:status=ready\ntrue").unwrap();
    app.type_text("label:Script condition", " // changed")
        .unwrap();
    assert!(
        !app.screen()
            .matches("text:Matched (true) — will trigger")
            .unwrap(),
        "editing script source must immediately invalidate stale test output"
    );

    // Dirty draft guard: external sidebar navigation prompts; Keep keeps draft; Discard closes editor AND runs continuation.
    app.press("role:button[Leave via sidebar]").unwrap();
    app.wait_for("role:button[Keep editing]").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    assert!(
        !app.screen().matches("text:navigated:sidebar").unwrap(),
        "Keep editing must not execute navigation continuation"
    );

    app.press("role:button[Leave via sidebar]").unwrap();
    app.wait_for("role:button[Discard changes]").unwrap();
    app.press("role:button[Discard changes]").unwrap();
    app.wait_for("text:navigated:sidebar").unwrap();
    assert!(
        !app.screen().matches("role:button[Save]").unwrap(),
        "Discard changes must actually close editor"
    );

    // Create fresh automation with empty title -> auto-title + steering targeting Release Pipeline.
    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:button[Save]").unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.wait_for("role:button[Release Pipeline]").unwrap();
    app.press("role:button[Release Pipeline]").unwrap();
    app.type_text(
        "label:Message to send",
        "Check nightly builds and report failures",
    )
    .unwrap();
    app.press("role:button[Save]").unwrap();
    app.wait_for("text:create:Check nightly builds and report failures:steering:session-release")
        .unwrap();
}

#[test]
fn workbench_nsh_json_bundles_working_iana_timezones_for_native_nsh() {
    // Copy app/nsh.json into an isolated tempdir so parallel tests never write inside the checkout.
    let temp = TempDir::new("tz-probe");
    let app_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("app");
    std::fs::copy(app_dir.join("nsh.json"), temp.path().join("nsh.json")).unwrap();
    let core_path = app_dir
        .join("automationsCore.ts")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let probe_path = temp.path().join("probe.tsx");
    std::fs::write(
        &probe_path,
        format!(
            r#"
import {{ mount, Text }} from 'nsh';
import {{ applyDraftTimeZoneChange, createEditorDraft, msToWallClock, supportedTimeZones, validateAndBuildInput, wallClockToMs }} from '{core_path}';

mount(() => {{
  const zones = supportedTimeZones();
  const hasNy = zones.includes('America/New_York');
  const summer = wallClockToMs({{ year: 2026, month: 7, day: 15, hour: 9, minute: 30 }}, 'America/New_York');
  const winter = msToWallClock(Date.UTC(2027, 0, 15, 14, 30), 'America/New_York');
  const gap = wallClockToMs({{ year: 2027, month: 3, day: 28, hour: 2, minute: 30 }}, 'Europe/Berlin');
  // Choose a valid IANA zone that is neither bundled in app/nsh.json nor the host OS timezone.
  const hostTz = new Intl.DateTimeFormat().resolvedOptions().timeZone;
  const unbundledZone = hostTz === 'Pacific/Honolulu' ? 'Pacific/Kiritimati' : 'Pacific/Honolulu';
  const unbundledClock = msToWallClock(Date.UTC(2026, 6, 15, 12, 0), unbundledZone);
  const now = Date.UTC(2026, 11, 3, 4, 0, 0);
  const session = {{
    id: 's-1',
    title: 'Main',
    archived: false,
    workspace: {{ path: '/tmp/ws' }},
    permissions: {{ access: 'workspace_write', requestPermissions: false }},
    boundaryRevision: 1,
    binding: {{ id: '00000000-0000-0000-0000-000000000001', permissionEpoch: 1 }},
    backend: {{ kind: 'model', connectionId: 'main', modelId: 'gpt-5', thinkingLevel: null }},
  }} as any;
  const foreignDetail = {{
    revision: 1,
    timezone: unbundledZone,
    misfire: 'skip',
    approved: true,
    pendingFire: null,
    task: {{
      id: 't-hi',
      title: 'Foreign weekly',
      intent: {{ kind: 'text', body: 'Check' }},
      schedule: {{ kind: 'calendar', recurrence: 'weekly', anchorAt: Date.UTC(2024, 0, 3, 19, 0) }},
      effect: {{ kind: 'session', delivery: 'steering', target: {{ sessionId: 's-1', workspace: session.workspace, permissions: session.permissions, boundaryRevision: 1, binding: session.binding }}, model: {{ connectionId: 'main', modelId: 'gpt-5' }}, thinkingLevel: null }},
      status: 'active',
      fireCount: 0,
      createdBy: {{ kind: 'user' }},
      createdAt: now,
      updatedAt: now,
      runs: [],
      lastError: null,
    }},
  }} as any;
  const foreignDraft = createEditorDraft(foreignDetail, 's-1', 'UTC', now, 'edit');
  const rejectedEdit = validateAndBuildInput({{ ...foreignDraft, repeatWeekday: 7 }}, session, foreignDetail, now);
  const weeklyAnchor = Date.UTC(2031, 0, 7, 19, 0, 0);
  const foreignWeeklyFuture = {{
    ...foreignDetail,
    task: {{ ...foreignDetail.task, schedule: {{ kind: 'calendar', recurrence: 'weekly', anchorAt: weeklyAnchor }} }},
  }} as any;
  const weeklyUtc = applyDraftTimeZoneChange(
    createEditorDraft(foreignWeeklyFuture, 's-1', 'UTC', now, 'edit'),
    'UTC',
    foreignWeeklyFuture,
    'edit',
    now,
  );
  const builtWeeklyUtc = validateAndBuildInput(weeklyUtc, session, foreignWeeklyFuture, now);
  const foldRunAt = Date.parse('2027-11-07T06:30:45.300Z');
  const foldExpiresAt = Date.parse('2027-11-07T06:45:12.800Z');
  const foreignOnce = {{
    ...foreignDetail,
    task: {{ ...foreignDetail.task, id: 't-once-hi', schedule: {{ kind: 'once', runAt: foldRunAt }}, expiresAt: foldExpiresAt }},
  }} as any;
  const foreignOnceDraft = createEditorDraft(foreignOnce, 's-1', 'UTC', now, 'edit');
  const switchedToNy = applyDraftTimeZoneChange(foreignOnceDraft, 'America/New_York', foreignOnce, 'edit', now);
  const builtNy = validateAndBuildInput(switchedToNy, session, foreignOnce, now);
  const ok =
    hasNy &&
    summer === Date.UTC(2026, 6, 15, 13, 30) &&
    winter?.hour === 9 &&
    winter?.minute === 30 &&
    gap === null &&
    unbundledClock === null &&
    foreignDraft.repeatWeekday === 0 &&
    rejectedEdit.input === null &&
    rejectedEdit.errors.timezone === 'Enter a valid time zone' &&
    builtWeeklyUtc.input !== null &&
    builtWeeklyUtc.input.task.schedule.kind === 'calendar' &&
    builtWeeklyUtc.input.task.schedule.anchorAt === weeklyAnchor &&
    builtNy.input !== null &&
    builtNy.input.task.schedule.kind === 'once' &&
    builtNy.input.task.schedule.runAt === foldRunAt &&
    builtNy.input.task.expiresAt === foldExpiresAt;
  return <Text>{{ok ? 'tz-ok' : `tz-fail:${{hasNy}}:${{summer}}:${{winter?.hour}}:${{gap}}:${{unbundledClock}}:${{foreignDraft.repeatWeekday}}:${{rejectedEdit.errors.timezone}}:${{builtWeeklyUtc.input?.task.schedule.kind}}:${{builtNy.input?.task.schedule.kind}}:${{builtNy.input?.task.expiresAt}}`}}</Text>;
}});
"#
        ),
    )
    .unwrap();

    let sets = vec![nsh_base::registry()];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: probe_path.canonicalize().unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let config = nsh_engine::EngineConfig {
        viewport: Size::new(px(400.0), px(200.0)),
        environment: Environment {
            os: Os::MacOs,
            idiom: Idiom::Desktop,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    };
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:tz-ok").unwrap();
}

#[test]
fn scope_switch_cancels_clear_confirm_stale_session_cursor_stops_looping_and_page2_detail_survives_refresh_error()
 {
    let temp = TempDir::new("edge-cases");
    let app_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("app");
    let auto_path = app_dir
        .join("Automations.tsx")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let host_path = app_dir
        .join("host.ts")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let locale_path = app_dir
        .join("localeCatalog.ts")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");

    let entry = temp.path().join("edge_cases.tsx");
    std::fs::write(
        &entry,
        format!(
            r#"
import {{ mount, signal, Text, View }} from 'nsh';
import {{ Button }} from 'nsh/base';
import {{ Automations }} from '{auto_path}';
import {{ HostProvider, type Host }} from '{host_path}';
import {{ installWorkbenchLocaleCatalog }} from '{locale_path}';

mount(() => {{
  installWorkbenchLocaleCatalog();

  const sessionA = {{
    id: 'session-a',
    title: 'Session Alpha',
    kind: 'agent',
    archived: false,
    pinned: false,
    updatedAt: 1_765_000_000_000,
    createdAt: 1_764_000_000_000,
    activity: 'idle',
    unread: false,
    pendingInteractions: 0,
    workspace: {{ path: '/Users/dev/alpha' }},
    permissions: {{ access: 'workspace_write', requestPermissions: false }},
    boundaryRevision: 1,
    binding: {{ id: '00000000-0000-0000-0000-000000000001', permissionEpoch: 1 }},
    backend: {{ kind: 'model', connectionId: 'main', modelId: 'gpt-5', thinkingLevel: null }},
  }};

  const makeSummary = (id: string, title: string, status: string) => ({{
    id,
    revision: 1,
    title,
    sessionId: sessionA.id,
    sessionTitle: sessionA.title,
    workspacePath: sessionA.workspace.path,
    schedule: {{ kind: 'once', runAt: Date.UTC(2026, 11, 2, 10, 0) }},
    timezone: 'UTC',
    startsNewSession: false,
    script: false,
    approved: true,
    status,
    nextFireAt: status === 'active' ? Date.UTC(2026, 11, 4, 9, 0) : null,
    lastFireAt: Date.UTC(2026, 11, 2, 10, 0),
    lastOutcome: 'ok',
    fireCount: 1,
    createdAt: 1_764_000_000_000,
    updatedAt: 1_765_000_000_000,
    pendingFire: null,
    lastError: null,
  }});

  const makeDetail = (id: string, title: string, body: string) => ({{
    revision: 1,
    timezone: 'UTC',
    misfire: 'skip',
    approved: true,
    pendingFire: null,
    task: {{
      id,
      title,
      intent: {{ kind: 'text', body }},
      schedule: {{ kind: 'once', runAt: Date.UTC(2026, 11, 2, 10, 0) }},
      effect: {{
        kind: 'session',
        delivery: 'steering',
        target: {{
          sessionId: sessionA.id,
          workspace: sessionA.workspace,
          permissions: sessionA.permissions,
          boundaryRevision: 1,
          binding: sessionA.binding,
        }},
        model: {{ connectionId: 'main', modelId: 'gpt-5' }},
        thinkingLevel: null,
      }},
      status: 'active',
      nextFireAt: Date.UTC(2026, 11, 4, 9, 0),
      lastFireAt: null,
      fireCount: 0,
      maxFires: null,
      expiresAt: null,
      createdBy: {{ kind: 'user' }},
      createdAt: 1_764_000_000_000,
      updatedAt: 1_765_000_000_000,
      runs: [],
      lastError: null,
    }},
  }});

  const sessionFilter = signal<string | null>('session-a');
  const clearCalls = signal(0);
  const sessionStartCalls = signal(0);
  const page3StaleCalls = signal(0);
  const leaveResult = signal('none');
  let sessionStartCount = 0;
  let page3StaleCount = 0;
  let leaveGuard: ((after: () => void, onCancel?: () => void) => boolean) | null = null;
  let globalWaiter: ((v: any) => void) | null = null;
  let scopedWaiter: ((v: any) => void) | null = null;
  let failRev1Page3 = true;
  let failRev2Page2 = true;

  const sessionB = {{
    ...sessionA,
    id: 'session-b',
    title: 'Session Beta',
  }};

  const host = {{
    query: async (_service: string, method: string, input: any) => {{
      await Promise.resolve();
      if (method === 'observe') return {{ session: sessionA }};
      if (method === 'list') {{
        if (input.position?.kind === 'start') {{
          sessionStartCount += 1;
          sessionStartCalls.set(sessionStartCount);
          return {{ sessions: [sessionA], after: 'c-page-2', revision: 'r1' }};
        }}
        if (input.position?.kind === 'after' && input.position.cursor === 'c-page-2') {{
          // Page 2 succeeds; page 3 always hits agent_catalog_changed to test 3+-page restart budget.
          return {{ sessions: [sessionB], after: 'c-page-3', revision: 'r1' }};
        }}
        if (input.position?.kind === 'after' && input.position.cursor === 'c-page-3') {{
          page3StaleCount += 1;
          page3StaleCalls.set(page3StaleCount);
          throw new Error('agent_catalog_changed');
        }}
      }}
      if (method === 'schedules') {{
        if (input.kind === 'get') {{
          if (input.taskId === 't-p2') {{
            return {{ kind: 'task', detail: makeDetail('t-p2', 'Page Two Task', 'Page 2 detail body') }};
          }}
          return {{ kind: 'task', detail: makeDetail('t-p1', 'Page One Task', 'Page 1 detail body') }};
        }}
        if (input.kind === 'list' && input.cursor === 'c1') {{
          if (input.expectedRevision === 2 && failRev2Page2) {{
            failRev2Page2 = false;
            throw new Error('transient page 2 failure');
          }}
          return {{
            kind: 'page',
            revision: input.expectedRevision,
            tasks: [makeSummary('t-p2', 'Page Two Task', 'active')],
            nextCursor: input.expectedRevision === 1 ? 'c2' : null,
            counts: {{ active: input.expectedRevision === 1 ? 3 : 2, paused: 0, finished: 2, clearableFinished: 2, total: input.expectedRevision === 1 ? 5 : 4 }},
          }};
        }}
        if (input.kind === 'list' && input.cursor === 'c2') {{
          if (input.expectedRevision === 1 && failRev1Page3) {{
            failRev1Page3 = false;
            throw new Error('transient page 3 failure');
          }}
          return {{
            kind: 'page',
            revision: input.expectedRevision,
            tasks: [makeSummary('t-p3', 'Page Three Task', 'active')],
            nextCursor: null,
            counts: {{ active: 3, paused: 0, finished: 2, clearableFinished: 2, total: 5 }},
          }};
        }}
      }}
      throw new Error(method);
    }},
    subscribe: async (_service: string, method: string, input: any) => {{
      if (method !== 'watchSchedules') throw new Error(method);
      if (!input.sessionId) {{
        // Deliberately delay global scope's first page to test cross-scope clear confirmation race.
        return {{
          async next() {{
            return new Promise((resolve) => {{
              globalWaiter = resolve;
            }});
          }},
          async close() {{
            if (globalWaiter) {{
              globalWaiter(null);
              globalWaiter = null;
            }}
          }},
        }};
      }}
      let first = true;
      return {{
        async next() {{
          if (first) {{
            first = false;
            return {{
              kind: 'page',
              revision: 1,
              tasks: [
                makeSummary('t-p1', 'Page One Task', 'active'),
                makeSummary('t-f1', 'Done One', 'completed'),
                makeSummary('t-f2', 'Done Two', 'expired'),
              ],
              nextCursor: 'c1',
              counts: {{ active: 2, paused: 0, finished: 2, clearableFinished: 2, total: 4 }},
            }};
          }}
          return new Promise((resolve) => {{
            scopedWaiter = resolve;
          }});
        }},
        async close() {{
          if (scopedWaiter) {{
            scopedWaiter(null);
            scopedWaiter = null;
          }}
        }},
      }};
    }},
    control: async (method: string, input: any) => {{
      if (method === 'schedule' && input.kind === 'clear_finished') {{
        clearCalls.set(clearCalls() + 1);
      }}
      throw new Error('unexpected control: ' + method);
    }},
  }} as unknown as Host;

  return (
    <HostProvider value={{host}}>
      <View style={{{{ flex: 1, minHeight: 0 }}}}>
        <View style={{{{ flexDirection: 'row', gap: 8, height: 28 }}}}>
          <Button
            accessibilityLabel="Push rev2"
            onPress={{() => {{
              if (scopedWaiter) {{
                const w = scopedWaiter;
                scopedWaiter = null;
                w({{
                  kind: 'page',
                  revision: 2,
                  tasks: [
                    makeSummary('t-p1', 'Page One Task', 'active'),
                    makeSummary('t-f1', 'Done One', 'completed'),
                    makeSummary('t-f2', 'Done Two', 'expired'),
                  ],
                  nextCursor: 'c1',
                  counts: {{ active: 2, paused: 0, finished: 2, clearableFinished: 2, total: 4 }},
                }});
              }}
            }}}}
          >
            <Text>Push rev2</Text>
          </Button>
          <Button
            accessibilityLabel="Leave via pane"
            onPress={{() => {{
              if (!leaveGuard) {{
                leaveResult.set('true');
                return;
              }}
              void new Promise<boolean>((resolve) => {{
                leaveGuard!(
                  () => resolve(true),
                  () => resolve(false),
                );
              }}).then((ok) => leaveResult.set(String(ok)));
            }}}}
          >
            <Text>Leave via pane</Text>
          </Button>
          <Text>{{`clear-calls:${{clearCalls()}}`}}</Text>
          <Text>{{`session-start-calls:${{sessionStartCalls()}}`}}</Text>
          <Text>{{`page3-stale-calls:${{page3StaleCalls()}}`}}</Text>
          <Text>{{`leave-result:${{leaveResult()}}`}}</Text>
        </View>
        <Automations
          selected={{() => sessionA.id}}
          sessionFilter={{sessionFilter}}
          clearSessionFilter={{() => sessionFilter.set(null)}}
          browserHeader={{() => ({{
            navigationDocked: true,
            previewDocked: false,
            expanded: true,
            hidden: false,
            toggle() {{}},
          }})}}
          commands={{() => {{}}}}
          openConversation={{() => {{}}}}
          registerLeaveGuard={{(guard) => {{ leaveGuard = guard; }}}}
        />
      </View>
    </HostProvider>
  );
}});
"#
        ),
    )
    .unwrap();

    let mut app = start_entry(&entry, 1100.0, 760.0);

    // 1. Initial 3-page load where page 2 succeeds and page 3 fails transiently MUST still show Page Two Task + Retry.
    app.wait_for("text:Page Two Task").unwrap();
    app.wait_for("role:button[Retry]").unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for("text:Page Three Task").unwrap();
    app.press("role:button[Page Two Task]").unwrap();
    app.wait_for("text:Page 2 detail body").unwrap();

    // 2. Minor #7b: once a complete snapshot exists, rev 2 failing on page 2 MUST keep Page Two Task detail mounted + Retry.
    app.press("role:button[Push rev2]").unwrap();
    app.wait_for("role:button[Retry]").unwrap();
    app.wait_for("text:Page 2 detail body").unwrap();
    app.press("role:button[Retry]").unwrap();
    app.wait_for("text:Page 2 detail body").unwrap();

    // 3. Major #6 (3+-page stale cursor): page 1 & page 2 succeed, page 3 always returns agent_catalog_changed.
    //    Restart budget must NOT reset on intermediate page 2: at most 2 page-3 attempts / 2 start loads, then stop & show Retry.
    app.press("role:button[New automation]").unwrap();
    app.wait_for("role:button[Conversation]").unwrap();
    app.press("role:button[Conversation]").unwrap();
    app.wait_for("role:button[Session Alpha]").unwrap();
    app.type_text("label:Search conversations…", "zzz").unwrap();
    app.wait_for("role:button[Retry]").unwrap();
    app.wait_for("text:page3-stale-calls:2").unwrap();
    app.wait_for("text:session-start-calls:2").unwrap();
    // Dismiss picker, dirty the title, and test async pane leave() Keep/Discard (Major #5).
    app.press("role:button[Conversation]").unwrap();
    app.type_text("label:Name", "Dirty room leave").unwrap();
    app.press("role:button[Leave via pane]").unwrap();
    app.wait_for("text:Discard unsaved changes?").unwrap();
    app.press("role:button[Keep editing]").unwrap();
    app.wait_for("text:leave-result:false").unwrap();
    app.wait_for("label:Name").unwrap();
    app.press("role:button[Leave via pane]").unwrap();
    app.wait_for("text:Discard unsaved changes?").unwrap();
    app.press("role:button[Discard changes]").unwrap();
    app.wait_for("text:leave-result:true").unwrap();
    app.wait_for("role:tab[Finished]").unwrap();

    // 4. Blocker #7: open scoped Clear finished confirmation in Session Alpha, then clear filter (global page delayed).
    //    Confirmation MUST disappear immediately and clear_finished MUST NEVER fire.
    app.press("role:tab[Finished]").unwrap();
    app.wait_for("text:2 finished").unwrap();
    app.press("role:button[Clear finished]").unwrap();
    app.wait_for("text:Delete 2 finished automations?").unwrap();
    app.press("role:button[Clear filter]").unwrap();
    assert!(
        !app.screen()
            .matches("text:Delete 2 finished automations?")
            .unwrap(),
        "switching scope must immediately cancel prior scope's clear confirmation"
    );
    assert!(
        !app.screen().matches("role:button[Clear finished]").unwrap(),
        "clear button must not stay active while new scope is still loading"
    );
    app.wait_for("text:clear-calls:0").unwrap();
}

#[test]
fn conversation_stage_stacks_composer_below_conversation_when_automations_closed() {
    let temp = TempDir::new("conversation-stage-layout");
    let surface_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../plugins/agent/conversations/ui/SessionSurface.tsx")
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let surface_path = surface_path.strip_prefix("//?/").unwrap_or(&surface_path);
    let entry = temp.path().join("entry.tsx");
    std::fs::write(
        &entry,
        format!(
            r#"
import {{ mount, signal, Text, View }} from 'nsh';
import {{ Button }} from 'nsh/base';
import {{ conversationStageStyle }} from '{surface_path}';

mount(() => {{
  const automationsOpen = signal(false);
  return (
    <View style={{{{ flex: 1, width: '100%', height: '100%' }}}}>
      <Button onPress={{() => automationsOpen.set(!automationsOpen())}}>
        <Text>Toggle automations</Text>
      </Button>
      <View testID="stage" style={{conversationStageStyle(false, automationsOpen())}}>
        <View testID="conversation" style={{{{ flex: 1, minHeight: 0 }}}}>
          <Text>Conversation body</Text>
        </View>
        <View testID="composer" style={{{{ height: 80 }}}}>
          <Text>Composer body</Text>
        </View>
      </View>
    </View>
  );
}});
"#
        ),
    )
    .unwrap();

    let mut app = start_entry(&entry, 1000.0, 700.0);
    app.wait_for("text:Conversation body").unwrap();
    app.wait_for("text:Composer body").unwrap();

    let layout = |app: &Headless, selector: &str| {
        let screen = app.screen();
        let id = screen.id(selector).unwrap();
        screen
            .layout_nodes()
            .into_iter()
            .find(|node| node.id == id)
            .unwrap()
            .bounds
    };

    let conversation = layout(&app, "id:conversation");
    let composer = layout(&app, "id:composer");
    assert!(
        f32::from(composer.top()) >= f32::from(conversation.bottom()) - 1.0,
        "composer must sit below conversation vertically, not beside it in a row (conversation={conversation:?}, composer={composer:?})"
    );
    assert!(
        (f32::from(composer.left()) - f32::from(conversation.left())).abs() <= 1.0
            && (f32::from(composer.size.width) - f32::from(conversation.size.width)).abs() <= 1.0,
        "composer and conversation must share the full stage column width (conversation={conversation:?}, composer={composer:?})"
    );

    // Opening Automations must hide the conversation stage (display: none).
    app.press("role:button[Toggle automations]").unwrap();
    assert!(
        !app.screen().matches("id:stage").unwrap(),
        "conversation stage must be hidden while Automations is open"
    );

    // Closing Automations must restore vertical column stacking.
    app.press("role:button[Toggle automations]").unwrap();
    app.wait_for("text:Composer body").unwrap();
    let restored_conversation = layout(&app, "id:conversation");
    let restored_composer = layout(&app, "id:composer");
    assert!(
        f32::from(restored_composer.top()) >= f32::from(restored_conversation.bottom()) - 1.0,
        "closing Automations must keep composer below conversation (conversation={restored_conversation:?}, composer={restored_composer:?})"
    );
}
