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

use std::time::{Duration, SystemTime};

use nsh_core::{
    Bounds, Points, Size,
    element::Instance,
    platform::{Environment, Idiom, Lifecycle, Os},
    prelude::px,
};
use nsh_testing::Headless;

const START_UNIX_SECONDS: u64 = 1_700_000_000;

#[nsh_core::element::class]
struct UsageHost;
#[nsh_core::element::class]
impl UsageHost {
    #[getter]
    pub fn system_locale(&self) -> String {
        "en".into()
    }
}

fn start(idiom: Idiom) -> Headless {
    let mut registry = crate::bindings::ui_registry();
    registry.value("host", || Instance::new(UsageHost));
    let sets = vec![nsh_base::registry(), registry];
    let bundle = nsh_bundler::bundle(&nsh_bundler::BundleOptions {
        entry: std::path::Path::new("tests/fixtures/usage-limits.tsx")
            .canonicalize()
            .unwrap(),
        minify: false,
        split: false,
        ui_sets: sets
            .iter()
            .flat_map(nsh_core::element::Registry::sets)
            .map(Into::into)
            .collect(),
        asset_root_from: Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")),
        ..Default::default()
    })
    .unwrap();
    let viewport = match idiom {
        Idiom::Terminal => Size::new(px(960.0), px(480.0)),
        _ => Size::new(px(760.0), px(520.0)),
    };
    Headless::start(nsh_engine::EngineConfig {
        viewport,
        clock: nsh_engine::Clock::manual(
            SystemTime::UNIX_EPOCH + Duration::from_secs(START_UNIX_SECONDS),
        ),
        environment: Environment {
            os: Os::MacOs,
            idiom,
            reduce_motion: true,
            ..Environment::default()
        },
        ui_sets: sets,
        ..nsh_engine::EngineConfig::new(nsh_engine::Bundle::source(bundle.code))
    })
    .unwrap()
}

fn bounds(app: &Headless, selector: &str) -> Bounds<Points> {
    app.screen().layout(selector).unwrap().unwrap().bounds
}

fn near(a: Points, b: Points, tolerance: f32) -> bool {
    let av = a.0;
    let bv = b.0;
    (av - bv).abs() <= tolerance
}

#[test]
fn usage_limits_grid_aligns_columns_and_spans_across_table_compact_and_terminal() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("text:Gemini Models").unwrap();
    app.wait_for("text:Purchased credits").unwrap();

    // Desktop table: paired group + period, unpaired span-2, disabled span, summary row.
    let group = bounds(&app, "text:Gemini Models");
    let five_h = bounds(&app, "text:5 hr >> nth=0");
    let pct_88 = bounds(&app, "text:88%");
    let reset_2h = bounds(&app, "text:in 2h");
    let weekly = bounds(&app, "text:Weekly");
    let pct_20 = bounds(&app, "text:20%");
    let reset_3d = bounds(&app, "text:in 3d");
    let session = bounds(&app, "text:Session");
    let pct_75 = bounds(&app, "text:75%");
    let burst = bounds(&app, "text:Burst");
    let burst_5h = bounds(&app, "text:5 hr >> nth=1");
    let disabled = bounds(&app, "text:Disabled");
    let credits = bounds(&app, "text:Purchased credits");
    let balance = bounds(&app, "text:-$12.5");

    assert!(near(group.origin.y, five_h.origin.y, 1.5));
    assert!(near(group.origin.y, pct_88.origin.y, 1.5));
    assert!(near(group.origin.y, reset_2h.origin.y, 1.5));
    assert!(group.origin.x < five_h.origin.x);
    assert!(five_h.origin.x < pct_88.origin.x);
    assert!(pct_88.origin.x < reset_2h.origin.x);

    assert!(weekly.origin.y > five_h.origin.y);
    assert!(near(weekly.origin.y, pct_20.origin.y, 1.5));
    assert!(near(weekly.origin.y, reset_3d.origin.y, 1.5));
    assert!(near(weekly.origin.x, five_h.origin.x, 1.5));
    assert!(near(pct_20.right(), pct_88.right(), 2.0));
    assert!(near(reset_3d.right(), reset_2h.right(), 2.0));

    assert!(session.origin.y > weekly.origin.y);
    assert!(near(session.origin.y, pct_75.origin.y, 1.5));
    assert!(near(session.origin.x, group.origin.x, 1.5));
    assert!(near(pct_75.right(), pct_88.right(), 2.0));

    assert!(burst.origin.y > session.origin.y);
    assert!(near(burst.origin.y, burst_5h.origin.y, 1.5));
    assert!(near(burst.origin.y, disabled.origin.y, 1.5));
    assert!(near(burst.origin.x, group.origin.x, 1.5));
    assert!(near(burst_5h.origin.x, five_h.origin.x, 1.5));
    assert!(near(disabled.right(), reset_2h.right(), 2.0));

    assert!(credits.origin.y > burst.origin.y);
    assert!(near(credits.origin.y, balance.origin.y, 1.5));
    assert!(near(credits.origin.x, group.origin.x, 1.5));
    assert!(near(balance.right(), reset_2h.right(), 2.0));

    // Compact layout: group heading sits above its period rows; metrics stay aligned.
    app.press("role:button[Compact]").unwrap();
    app.wait_for("text:Gemini Models").unwrap();
    let c_group = bounds(&app, "text:Gemini Models");
    let c_five_h = bounds(&app, "text:5 hr >> nth=0");
    let c_weekly = bounds(&app, "text:Weekly");
    let c_pct_88 = bounds(&app, "text:88%");
    let c_pct_20 = bounds(&app, "text:20%");
    let c_burst = bounds(&app, "text:Burst");
    let c_burst_5h = bounds(&app, "text:5 hr >> nth=1");
    let c_disabled = bounds(&app, "text:Disabled");

    assert!(c_group.origin.y < c_five_h.origin.y);
    assert!(near(c_five_h.origin.x, c_weekly.origin.x, 1.5));
    assert!(near(c_pct_20.right(), c_pct_88.right(), 2.0));
    assert!(c_burst.origin.y < c_burst_5h.origin.y);
    assert!(near(c_burst_5h.origin.y, c_disabled.origin.y, 1.5));

    // Localized compact popover with minWidth: 304 expands so long countdowns never overflow.
    app.press("role:button[French compact]").unwrap();
    app.wait_for("text:Hebdomadaire").unwrap();
    let popover = bounds(&app, "id:compact-popover");
    let fr_reset = app.screen().layout("text:/23.*59/").unwrap().unwrap();
    assert!(!fr_reset.clipped);
    assert!(
        fr_reset.bounds.right().0 <= popover.right().0 + 0.5,
        "French compact countdown overflowed popover: reset_right={}, popover_right={}",
        fr_reset.bounds.right().0,
        popover.right().0,
    );

    // Terminal grid: aligned columns + full-width summary rows (mixed and balance-only).
    let mut tui = start(Idiom::Terminal);
    tui.wait_for("text:Gemini Models").unwrap();
    let t_group = bounds(&tui, "text:Gemini Models");
    let t_five_h = bounds(&tui, "text:5 hr >> nth=0");
    let t_pct_88 = bounds(&tui, "text:88%");
    let t_reset_2h = bounds(&tui, "text:in 2h");
    let t_weekly = bounds(&tui, "text:Weekly");
    let t_pct_20 = bounds(&tui, "text:20%");
    let t_burst = bounds(&tui, "text:Burst");
    let t_disabled = bounds(&tui, "text:Disabled");
    let t_credits = bounds(&tui, "text:Purchased credits");
    let t_balance = bounds(&tui, "text:-$12.5");

    assert!(near(t_group.origin.y, t_five_h.origin.y, 1.0));
    assert!(near(t_group.origin.y, t_pct_88.origin.y, 1.0));
    assert!(near(t_group.origin.y, t_reset_2h.origin.y, 1.0));
    assert!(t_group.origin.x < t_five_h.origin.x);
    assert!(t_five_h.origin.x < t_pct_88.origin.x);
    assert!(t_pct_88.origin.x < t_reset_2h.origin.x);
    assert!(near(t_weekly.origin.x, t_five_h.origin.x, 1.0));
    assert!(near(t_weekly.origin.y, t_pct_20.origin.y, 1.0));
    assert!(near(t_burst.origin.y, t_disabled.origin.y, 1.0));
    assert!(near(t_credits.origin.y, t_balance.origin.y, 1.0));
    assert!(t_credits.right() < t_balance.origin.x);

    // Balance-only provider in terminal must not collapse into a 2-cell zero-width grid.
    tui.press("role:button[Balance]").unwrap();
    tui.wait_for("text:Purchased credits").unwrap();
    let solo_credits = bounds(&tui, "text:Purchased credits");
    let solo_balance = bounds(&tui, "text:-$12.5");
    assert!(near(solo_credits.origin.y, solo_balance.origin.y, 1.0));
    assert!(
        solo_credits.size.width.0 >= 100.0 && solo_balance.size.width.0 >= 40.0,
        "balance-only terminal row collapsed: credits={solo_credits:?}, balance={solo_balance:?}",
    );
}

#[test]
fn settings_row_below_toggles_layout_aligns_with_label_and_keeps_tooltip_and_press() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("text:Gemini Models").unwrap();

    let expanded_row = bounds(&app, "role:button[Provider]");
    let brand = bounds(&app, "label:Brand mark");
    let provider = bounds(&app, "text:Provider");
    let group = bounds(&app, "text:Gemini Models");

    // Leading stays anchored to the top header row; below aligns with the label left edge.
    assert!(near(brand.center().y, provider.center().y, 12.0));
    assert!(brand.center().y < expanded_row.center().y);
    assert!(near(group.origin.x, provider.origin.x, 1.5));

    // Hovering a reset countdown inside the clickable row opens its tooltip, and clicking it directly still activates the row.
    app.hover("text:in 2h").unwrap();
    app.fast_forward(Duration::from_millis(600)).unwrap();
    app.wait_for("text:/^Resets /").unwrap();

    app.press("text:in 2h").unwrap();
    app.wait_for("text:/Presses: 1$/").unwrap();

    // Toggling below -> undefined unmounts usage limits and shrinks back to single-row height.
    app.press("role:button[Toggle below]").unwrap();
    assert!(!app.screen().matches("text:Gemini Models").unwrap());
    let compact_row = bounds(&app, "role:button[Provider]");
    assert!(compact_row.size.height < expanded_row.size.height);

    app.press("role:button[Provider]").unwrap();
    app.wait_for("text:/Presses: 2$/").unwrap();

    // Toggling undefined -> defined remounts usage limits cleanly.
    app.press("role:button[Toggle below]").unwrap();
    app.wait_for("text:Gemini Models").unwrap();
    let remounted_row = bounds(&app, "role:button[Provider]");
    assert!(near(
        remounted_row.size.height,
        expanded_row.size.height,
        1.5
    ));

    // SettingsSwitch toggling an internal <If> inside below preserves the Switch node and collapses/restores height.
    let switch_id = app.screen().id("role:switch[Agent]").unwrap();
    app.wait_for("text:Agent credits").unwrap();
    let expanded_switch = bounds(&app, "id:agent-switch-row");
    app.press("role:switch[Agent]").unwrap();
    assert!(!app.screen().matches("text:Agent credits").unwrap());
    assert_eq!(app.screen().id("role:switch[Agent]").unwrap(), switch_id);
    assert!(bounds(&app, "id:agent-switch-row").size.height < expanded_switch.size.height);
    app.press("role:switch[Agent]").unwrap();
    app.wait_for("text:Agent credits").unwrap();
    assert_eq!(app.screen().id("role:switch[Agent]").unwrap(), switch_id);
    assert!(near(
        bounds(&app, "id:agent-switch-row").size.height,
        expanded_switch.size.height,
        1.5
    ));
}

#[test]
fn usage_limits_clock_updates_countdown_and_long_period_pace_across_lifecycle_and_idiom() {
    let mut app = start(Idiom::Desktop);
    app.wait_for("text:Gemini Models").unwrap();

    // Short window: pauses in background, syncs on resume, stops once expired.
    app.press("role:button[Short]").unwrap();
    app.wait_for("text:in 2m").unwrap();
    app.wait_for("text:/^Timers: 1 /").unwrap();

    app.set_environment("background", |env| {
        env.lifecycle = Lifecycle::Background;
    })
    .unwrap();
    app.wait_for("text:/^Timers: 0 /").unwrap();
    app.fast_forward(Duration::from_secs(60)).unwrap();
    assert!(app.screen().matches("text:in 2m").unwrap());

    app.set_environment("active", |env| {
        env.lifecycle = Lifecycle::Active;
    })
    .unwrap();
    app.wait_for("text:in 1m").unwrap();
    app.wait_for("text:/^Timers: 1 /").unwrap();

    app.fast_forward(Duration::from_secs(60)).unwrap();
    app.wait_for("text:Soon").unwrap();
    app.wait_for("text:/^Timers: 0 /").unwrap();

    // Refreshing limits while already unticked (false -> false) still syncs the clock so recently expired windows show Soon without a stale pace marker.
    app.fast_forward(Duration::from_secs(5 * 60)).unwrap();
    app.press("role:button[Stale]").unwrap();
    app.wait_for("text:Cached").unwrap();
    app.wait_for("text:Soon").unwrap();
    app.wait_for("text:/^Timers: 0 /").unwrap();
    assert!(!app.screen().matches("id:usage-pace-marker").unwrap());

    // Long window (30d period, 10d until reset): desktop keeps ticking to move the pace marker.
    app.press("role:button[Long]").unwrap();
    app.wait_for("text:Monthly plan").unwrap();
    app.wait_for("text:/^Timers: 1 /").unwrap();
    let initial_pace_x = bounds(&app, "id:usage-pace-marker").origin.x.0;

    app.fast_forward(Duration::from_secs(3 * 86_400)).unwrap();
    let later_pace_x = bounds(&app, "id:usage-pace-marker").origin.x.0;
    assert!(
        later_pace_x < initial_pace_x - 5.0,
        "expected pace marker to move left: before={initial_pace_x}, after={later_pace_x}"
    );

    app.fast_forward(Duration::from_secs(8 * 86_400)).unwrap();
    app.wait_for("text:Soon").unwrap();
    app.wait_for("text:/^Timers: 0 /").unwrap();

    // Terminal has no pace bar, so a >7d window must not schedule a timer.
    let mut tui = start(Idiom::Terminal);
    tui.wait_for("text:Gemini Models").unwrap();
    tui.press("role:button[Long]").unwrap();
    tui.wait_for("text:Monthly plan").unwrap();
    tui.wait_for("text:/^Timers: 0 /").unwrap();
    tui.fast_forward(Duration::from_secs(120)).unwrap();
    tui.wait_for("text:/^Timers: 0 /").unwrap();
}
