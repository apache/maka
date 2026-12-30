# Performance

Performance is the project's first priority; the rules are in `AGENTS.md`. Changes to hot paths come with before /
after `nsh test --trace` timings and item counts (`nsh trace` before it, in the records below). Current baselines
(Apple Silicon except where noted):

Prepare a paragraph of many spans in linear time (`nsh-platform-linux` `text.rs`, 2026-12-24, Linux x86_64, this crate
optimized, against `f8eb299a8`): `natural_line_heights` walked every span, placeholder and fallback run for each run and span,
and inserted each line height into a `PangoAttrList` out of order, which walks the list from its start. The ranges are searched
now, and from 256 line heights on the list is made anew in order. A paragraph with nothing to add is no longer laid out twice.

`cargo test -p nsh-platform-linux --lib bench_prepare_many_spans -- --ignored --nocapture` (prepare and measure one paragraph,
middle of three runs' medians of 15):

| Spans | Latin with `lineHeight`, before | After | Chinese and Latin, before | After |
|---:|---:|---:|---:|---:|
| 1 | 3.6 µs | 3.5 µs | 9.5 µs | 9.7 µs |
| 10 | 37.9 µs | 25.1 µs | 52.9 µs | 52.9 µs |
| 100 | 0.33 ms | 0.21 ms | 0.49 ms | 0.48 ms |
| 1,000 | 3.4 ms | 2.1 ms | 7.3 ms | 4.8 ms |
| 2,000 | 7.2 ms | 4.3 ms | 22.1 ms | 10.8 ms |

Prepare a paragraph with several fonts in linear time (`nsh-platform-linux` `text.rs`, 2026-12-23, Linux x86_64, this crate
optimized, against `26ac11e21`): `natural_line_heights` asked Pango for the extents of the whole line once per font run, and
Pango walks every run for them, so the time grew with the square of the length. It now takes the line's baseline from the
layout iterator, which has it stored. The layouts are the same.

`cargo test -p nsh-platform-linux --lib bench_prepare_mixed_paragraph -- --ignored --nocapture` (medians of 15, Chinese with
Latin words in one paragraph; Latin alone does not change):

| Characters | Before | After |
|---:|---:|---:|
| 500 | 2.4 ms | 0.25 ms |
| 1,000 | 9.0 ms | 0.48 ms |
| 2,000 | 34.6 ms | 0.94 ms |
| 4,000 | 136.4 ms | 1.85 ms |

Skip unchanged `<Input>` relayout on typing and IME composition (`nsh-core`
`core/{input,nodes,text_measure,layout_tree,commit,mount,mod,config}.rs`, 2026-12-22, Apple M1 Max, release with
`lto = "thin"`, against `cdffde3ad`):

- `Core::measure_input_now` previously marked the input's layout dirty and set `self.needs_layout = true` on every
  text/composition edit, triggering a full `relayout` pass (`relayout_boundaries`, `layout_main`, `emit_frames`,
  `sync_culled`, `update_lists(true)`, `place_followers(true)`, `place_overlays`) on every keystroke even when the
  input's dimensions and baseline did not change. `Core::input_composing` also forced a relayout on composition end
  solely to re-report `onContentSizeChange`.
- When an input is already created, laid out, visible, clean, off a terminal grid, and its `field` style sample is
  unchanged (`same_field`), `measure_input_now` now skips `mark_dirty` and `needs_layout = true` immediately for
  unchanged-text placeholder flips and non-baseline single-line inputs on `uniform_input_line_height()` engines, and
  otherwise replays Taffy's recorded queries via `LayoutTree::measures_as_before` (releasing `cx.prepared` and
  truncating `measure_cache.prepared_layouts` immediately when not resizing). `measure_leaf_size` clears phantom
  `scrollable_overflow_rect` on input leaves and restores assigned positive heights in `PerformLayout` so fixed-height
  inputs skip shaping the edited value in `measure_content` while preserving CSS Flexbox §4.5 `SizingMode::ContentSize`
  automatic min-size checks. Inputs with `EventKind::ContentSizeChange` (including IME `settle`) queue into
  `Core::input_content_changed` and flush via `Core::flush_input_content_sizes` before `flush_text`.

`cargo test --release -p nsh-core --lib bench_input_typing_relayout -- --ignored --nocapture --test-threads=1`
(1280×800 chat-like tree with a 40-item sidebar, 8-button toolbar, 2,000-row culled `<Scroll>`, and composer `<Input>`;
three alternating rounds of saved baseline and optimized binaries, min–max of round medians):

| Workload (2,000-row culled tree + composer `<Input>`) | Before | After | Speedup (median) | `layouts/iter` |
|---|---:|---:|---:|---:|
| `single_line_auto_uniform` (single-line, uniform line height) | 76.47–78.49 µs | 0.58–0.59 µs | 132.7× | 12.00 → 0.00 |
| `single_line_fixed_height` (single-line, fixed `height: 36`, non-uniform) | 76.03–79.58 µs | 0.67–0.74 µs | 109.8× | 9.00 → 0.00 |
| `single_line_auto_non_uniform` (single-line, auto height, non-uniform) | 76.38–80.67 µs | 0.82–0.86 µs | 93.8× | 12.00 → 0.00 |
| `multiline_at_max_height` (multiline clamped at `maxHeight`) | 77.26–78.75 µs | 1.19–1.27 µs | 65.5× | 12.00 → 0.00 |
| `multiline_same_line` (multiline typing on line 1, `flex-1 min-w-0`) | 77.19–78.40 µs | 4.80–5.15 µs | 16.0× | 12.00 → 0.59 |
| `multiline_wrap_control` (control: multiline 1↔2 line wrap) | 77.61–77.82 µs | 79.18–81.25 µs | 0.97× | 14.00 → 14.00 |

`single_line_input_typing_skips_relayout_across_sizing_modes`,
`single_line_input_relayouts_when_non_uniform_line_height_grows`,
`multiline_input_skips_unchanged_and_max_height_relayouts_and_grows_or_shrinks_on_wrap`,
`skipped_relayout_still_reports_content_size_change_and_ime_settle`,
`baseline_aligned_input_relayouts_when_baseline_changes_and_skips_when_unchanged`,
`input_font_placeholder_and_multiline_prop_changes_still_relayout`, and
`shrinking_fixed_height_input_relayouts_when_auto_min_size_grows` pin all sizing modes, fallback height/baseline shifts,
`onContentSizeChange` / IME settle delivery, and post-commit `cx.prepared` release invariants.

Windows drag-selection caching, delta damage, line culling, and rounded-interior partial clips (`nsh-platform-windows`
`{selectable_view,text,mount,scroll,transition,animation,surface,render,render/corner_clip}.rs`, 2026-12-20, Windows 11
x86_64, release, against `6e0bae860`):

- **Drag hit-test cache and top-down `O(N)` collection (`selectable_view.rs`, `mount.rs`, `scroll.rs`, `transition.rs`,
  `animation.rs`, `surface.rs`)**: `Texts::of` previously walked the subtree twice per `PointerKind::Move` (`drag` and
  `report`), calling `view.to_root()` per text node (`O(N · depth)`) and four 3×3 `area.unproject()` inversions per
  node. `Texts::of` now accumulates `to_area: Mat4` top-down in `O(N)` (fast-pathing pure translations and skipping
  `hidden`/`concealed` subtrees) and caches `Texts` across a drag gesture (`Down` → `Move` → `Up` report), skipping
  `report()` on unchanged moves and `Texts::of` on empty non-dragging `end_batch`. `mount.rs` uses a conservative
  deny-list (`item_keeps_selection_geometry`, refining `ViewStyle`, `ViewProps`, and `Frame` inline), and native scroll
  / animation / transition geometry mutations call `selectable_view::invalidate_cache`. `Current::apply` replaces
  `O(K²)` `highlighted.contains` with a pointer-id `FxHashSet` when `old * new > 64`.
- **Incremental selection delta damage, vertical line culling, and cached overflow (`text.rs`)**: `text::set_area_range`
  and `text::select` compute the symmetric difference of `(old, new)` UTF-16 ranges and invalidate only the changed
  highlight bands via `NshView::changed_rect`. `Line` records `stop_range`, `ink_y`, and `max_em` during `lay_out`;
  `range_rects_clipped`, `background_rects_clipped`, and `Painter::paint_clipped` skip lines outside the range or
  current visible/damage vertical bounds (with conservative glyph and decoration overhang padding), and `DrawnText`
  caches `paint_overflow` and `decoration_reach`.
- **Partial-damage interior rect clip for rounded containers (`render.rs`, `render/corner_clip.rs`)**: on opaque targets
  with no open translucent layer, `DrawCx::clip_rounded` reuses `push_clip_rect` for both circular and continuous
  rounded clips of any size when every partial-frame damage rect stays clear of the four curved corners and any
  fractional straight edges, avoiding a Direct2D `PushLayer` copy on interior drag repaints.

`cargo test --release -p nsh-platform-windows --lib bench_area_drag_selection -- --ignored --nocapture --test-threads=1`
(three alternating rounds of saved baseline and optimized release binaries on an opaque `D2D1_ALPHA_MODE_IGNORE`
Direct2D target simulating two-buffer `SwapChain::to_draw` partial frames with GPU readback sync; 60 drag steps per
scenario, min–max and median speedup):

| Scenario (60 drag steps) | Before total (min–max) | After total (min–max) | Speedup (median) | `collect_walks` | `lines_drawn` | `rounded_layers` | `avg_dmg` |
|---|---:|---:|---:|---:|---:|---:|---:|
| `rows=200` (400×600 scrolled list) | 9.28–10.62 ms | 3.86–4.30 ms | 2.53× | 124 → 1 | 309 → 302 | 0 → 0 | 12.8% → 9.7% |
| `rows=500` (400×600 scrolled list) | 17.40–18.38 ms | 4.91–5.11 ms | 3.68× | 124 → 1 | 309 → 302 | 0 → 0 | 12.8% → 9.7% |
| `code_1000_rounded` (800×600, 1000-line `Text` in `rounded-xl` card) | 259.84–266.10 ms | 6.53–6.98 ms | 38.4× | 124 → 1 | 61,061 → 302 | 61 → 0 | 85.0% → 6.6% |
| `diff_120_chrome` (800×600, 360 `Text` nodes in `rounded-xl` card) | 17.14–19.39 ms | 6.74–6.96 ms | 2.68× | 124 → 1 | 164 → 164 | 58 → 0 | 7.3% → 4.4% |

`partial_drag_selection_matches_whole_frame_pixels_inside_rounded_card` (1.0× and 1.5× DPI) and
`partial_drag_with_backgrounds_decorations_and_shadows_matches_whole_frame` verify byte-for-byte Direct2D equivalence
against fresh whole frames; `native_scroll_invalidates_cached_drag_hit_test_geometry`,
`non_geometry_mount_batch_preserves_drag_cache_and_geometry_batch_invalidates_it`,
`top_down_collect_matches_root_unproject_under_transforms_and_skips_hidden`,
`selection_delta_computes_exact_symmetric_difference`, and `range_rects_stop_range_matches_full_scan_on_edge_cases` pin
cache invalidation, transform equivalence, and range-skip correctness.

List cell geometry during rebinding (`nsh-core` `core/lists.rs`, 2026-12-19, AMD Ryzen AI 9 H 365, Linux under WSL,
release against `eb7429f7a`). `Core::update_list` rounds a cell's size once per update and uses the same content
coordinate for the overscan bounds and placement. No geometry is reused across updates.

`cargo test --release -p nsh-engine --test engine bench_gallery_scroll -- --ignored --nocapture` and
`nsh test --trace`: medians of eight alternating pairs of saved release binaries pinned to the same logical CPU.
The benchmark times 196 rebinding frames per mode. Trace times are commit time, summed over the 48 scroll commits
for the last row, not elapsed time including the gesture.

| Workload | Before | After | Mount items before / after |
|---|---:|---:|---:|
| Gallery back to back | 49.75 µs/frame | 24.31 µs/frame | — |
| Gallery with caches flushed | 195.73 µs/frame | 175.52 µs/frame | — |
| Counter open (control) | 208.5 µs | 156 µs | 50 / 50 |
| Gallery open | 4794.5 µs | 4510 µs | 1633 / 1633 |
| Gallery `app.scroll("id:photos", 3000)` | 10352 µs | 8530 µs | 269 / 269 |

The scroll's lists phase fell from 3110.5 to 1772 µs. The trace printed the same mount items in the same order.
The counter does not exercise the changed path; its single-commit timings illustrate the noise in startup numbers.

Local culling `Column` cache invalidation (`nsh-core`
`core/{cull,frames,tree,mount,nodes,overlay,sticky,follow,style,props,mod,config}.rs`, 2026-12-18, Apple M3, release,
against `d47f1f3c5`):

- `Core::column_walk` previously cleared `self.columns` across all culled scroll views whenever `self.columns_epoch !=
  self.cull_epoch`, and `self.cull_epoch` was bumped unconditionally on every `Op` (`apply_op`) and every `relayout`
  (`commit_round`). Any unrelated update elsewhere in the tree (such as a header text tick or sibling relayout) forced
  the next `sync_culled` pass to reallocate `starts`/`ends` vectors and linearly rescan all `N` children of every long
  culled column.
- `self.columns` is now invalidated locally per parent via `invalidate_column` / `invalidate_parent_column` only when
  that parent's child list or a direct child's culling-relevant state (`frame`, `created` outside culling, `layout`,
  `fixed_view`, `sticky`, `follow`, transform presence) changes, or when a scroll view flips `horizontal`.
  `debug_verify_column` cross-checks cached columns against fresh `find_column` scans in debug tests.

`cargo test --release -p nsh-core --lib bench_cull_local_invalidation -- --ignored --nocapture` (20,000-row culled
`<Scroll>` with a sibling header; three alternating rounds of saved baseline and optimized binaries, min–max of round
medians):

| Workload (20,000 rows) | Before | After | Speedup (median) |
|---|---:|---:|---:|
| `unrelated_text_and_scroll_20k` (header `SetText` + scroll step) | 131.07–203.59 µs | 2.27–2.42 µs | 62.1× |
| `unrelated_relayout_and_scroll_20k` (header width relayout + scroll step) | 441.29–635.76 µs | 105.98–156.58 µs | 3.95× |
| `scroll_only_control_20k` (control: scroll without ops) | 2.27–2.55 µs | 2.30–3.31 µs | 1.01× |
| `column_row_resize_control_20k` (control: direct row resize + scroll) | 4.93–5.76 ms | 5.18–6.23 ms | 0.97× |

`column_cache_survives_unrelated_updates_and_invalidates_locally` pins cache retention across unrelated ops/relayouts
and local invalidation on direct-child transform and frame changes.

Keep layout clean when mounting a culled view with its frame (`nsh-core` `core/mount.rs`, 2026-12-18, Apple M3,
release, against `b10e27b00`):

- `Core::ensure_created` previously called `Core::mount_state` unconditionally, which reset `node.frame = Bounds::UNSET`,
  cleared `node.emitted = None`, and called `self.layout.mark_stale(layout)` (bubbling `stale = true` up to the scroll
  container and root) — even when `ensure_created` immediately emitted the already-computed `culled_frame`. As a result,
  every unrelated relayout after scrolling a new culled row into view bypassed `frames_stand` on the scroll container
  and walked all `N` children in `emit_frames_in`.
- `mount_state_inner` now preserves `node.frame`, `node.emitted`, and clean layout staleness when `culled_frame` and
  `node.emitted` are both present on plain views (excluding `Kind::Input`, `Kind::Scroll`, `follow`, and terminal grid),
  eliminating the redundant `mark_stale` propagation and `O(N)` `emit_frames_in` walk.

`cargo test --release -p nsh-core --lib bench_culled_mount_relayout -- --ignored --nocapture` (20,000-row culled
`<Scroll>` with a sibling header; three alternating rounds of saved baseline and optimized binaries, min–max of round
medians):

| Workload (20,000 rows) | Before | After | Speedup (median) |
|---|---:|---:|---:|
| `unrelated_relayout_after_culled_mount_20k` (scroll mount + unrelated header relayout) | 481.43–495.98 µs | 94.40–113.14 µs | 5.19× |
| `scroll_mount_and_unrelated_relayout_20k` (scroll mount and header relayout in one commit) | 478.75–524.18 µs | 94.46–128.70 µs | 3.93× |
| `unrelated_relayout_control_20k` (control: header relayout without new culled mount) | 93.96–122.88 µs | 94.00–111.65 µs | 0.98× |

`culled_mount_keeps_layout_clean_and_emits_frame_and_input_content` pins clean ancestor staleness across culled mounts
and unrelated relayouts while verifying `MountItem::Frame` and `MountItem::InputContent` emission.

Backdrop shader invalidation (`mark_shader_inputs`) and hit-testing (`find_hit_child`) (`nsh-core`
`core/{mod,config,props,style,order,tree,measure,overlay}.rs`, 2026-12-16, Linux x86_64, release, against `2a2d83bb3`):

- **`mark_shader_inputs` (`props.rs`)**: `draws_before` previously ran per backdrop `K` × per changed view `M` and
  called `stacks_before`, scanning the LCA's `children` twice (`O(K · M · N)`). Since pre-order draw order in a single
  tree is a strict total order, `mark_backdrop_readers` now reduces `changed` to its single earliest-drawn view `c*` (or
  marks all backdrops immediately when `changed` spans multiple roots), memoizes shared backdrop ancestor walks, and
  resolves rank ties in at most one pass per LCA level (`O(N + K + M)` worst-case and `O(D)` when untouched subtrees
  are large). Subtree effect marking also indexes `subtrees` by `Key` and stops walking once an ancestor has been
  visited.
- **`find_hit_child` (`measure.rs`)**: whenever a container had even a single ranked child (`zIndex != 0`,
  `position: sticky`, or a built-in scroll bar), every pointer hit/hover allocated a `Vec<Key>` of all `N` children and
  ran a full `sort_by_key` (`O(N log N)`). `find_hit_child` now tests positive ranked children via `Rare::ranked_children`
  (zero-alloc stack buffer up to 32), then plain children (`stack_rank == (0, false)`), then negative ranked children.
  For large parents (`>= 64` children), a `(cull_epoch, hit_epoch)`-cached `HitColumn` indexes monotonic plain children
  by exact 1D descendant hit bounds (`starts` + prefix-max `max_ends`) and binary-searches `lo..hi` in `O(log N)` with
  zero per-frame heap allocations.

Three alternating rounds of saved baseline and optimized release binaries (`cargo test --release -p nsh-core --lib
bench_find_hit_child -- --ignored --nocapture` and `bench_backdrop_shader_inputs`, min–max and median speedup):

| Workload | Before | After | Speedup (median) |
|---|---:|---:|---:|
| `find_hit_child` 10k rows + 1 sticky (`120×` hover / press) | 24.49–25.43 / 25.36–26.09 ms | 10.1–10.3 / 10.0–10.1 µs | 2,410× / 2,516× |
| `find_hit_child` 10k rows + 1 `zIndex` (`120×` hover / press) | 16.58–16.68 / 17.39–17.55 ms | 10.1–10.3 / 10.0–10.2 µs | 1,629× / 1,723× |
| `find_hit_child` 10k rows + 5 unordered sticky (`120×` hover / press) | 33.63–35.55 / 34.23–34.65 ms | 15.3–15.4 / 15.5–15.6 µs | 2,222× / 2,212× |
| `find_hit_child` 10k plain rows (`120×` hover / press) | 9.77–9.85 / 10.21–10.85 ms | 8.3–8.4 / 8.6–8.8 µs | 1,184× / 1,231× |
| `backdrop` commit (`N=4k, K=64, M=256`, changed after) | 12.11–12.88 ms | 37.4–39.6 µs | 318× |
| `backdrop` commit (`N=10k, K=64, M=256`, changed after) | 30.63–30.79 ms | 53.0–73.1 µs | 578× |
| `backdrop` commit (`N=10k, K=64, M=256`, mixed) | 12.14–12.34 ms | 61.3–63.9 µs | 192× |
| `backdrop` commit (10k untouched branch + `K=1, M=1` touched) | 0.5–0.5 µs | 0.4–0.4 µs | 1.25× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (50 ops, 50 mount items, 15 nodes; first
commit 543 µs, first frame 4,252 µs). `backdrop_marking_matches_reference_across_random_trees_and_z_indices`,
`backdrop_and_subtree_effect_on_same_node_marks_once`, and
`find_hit_child_matches_reference_across_ranked_stacked_walked_and_nested` pin exact equivalence with the reference
definitions across random trees, z-index/sticky ties, overflowing descendants, nested large containers, and
`ranked_ordered == false`.

Indexed component event handlers, responders, regions, and `O(released)` `forget_released` (`nsh-core`
`core/{components,views,slots}.rs`, 2026-12-15, Linux x86_64, release, against `06b6d3bef`):

- Replaced flat `Vec` storage for `Instance::event_handlers`, `Instance::responders`, and `Instance::regions` with
  `NodeId`-indexed `EventHandlers` / `Responders` (`FxHashMap`, matching `Handlers`) and `FxHashSet<u32>`. Mounting
  nested components with event listeners, updating/retarging slot responders, `route_emit`, and `responder_el` no longer
  scan the whole view linearly.
- Replaced host-wide `forget_released` scans (which collected all live `event_handlers` and called `sync_listened` with
  an `O(N²)` `iter().any` loop on every single released node, plus `O(N)` `retain` passes over `handlers`, `responders`,
  `bound`, and `regions`) with exact per-host `ReleasedHost` node/region tracking (`O(released)` cleanup) while skipping
  deferred cleanup entries for hosts already being torn down in `release_component`.

`cargo test --release -p nsh-core --lib bench_component_event_handlers_and_forget_released -- --ignored --nocapture`
(three alternating rounds of saved baseline and optimized binaries, min–max and median speedup; full `Core::commit()`
timings include `each` diffing and Taffy layout of all `N` rows):

| Workload (`N = 4,000` / `10,000` rows with event listeners & responders) | Before | After | Speedup (median) |
|---|---:|---:|---:|
| `pop_1_row` (full commit popping 1 row, 4k / 10k) | 4.52–4.60 / 24.31–24.59 ms | 0.98–1.01 / 3.28–3.80 ms | 4.56× / 7.32× |
| `delete_1_sibling` (full commit deleting 1 leading sibling, 4k / 10k) | 5.26–5.86 / 26.33–26.39 ms | 1.75–1.85 / 5.67–7.08 ms | 3.14× / 4.19× |
| `emit_200` (200 nested component emits on tail hosts, 4k / 10k) | 268.9–300.9 / 638.5–870.3 µs | 61.8–104.6 / 74.5–97.7 µs | 2.97× / 8.52× |
| `responder_10k` (10,000 `responder_el` lookups, 4k / 10k) | 5.91–5.95 / 14.53–14.67 ms | 41.2–48.4 / 40.3–80.8 µs | 138× / 357× |
| `mount` (full 10k-row mount + layout) | 180.69–185.32 ms | 173.97–176.03 ms | 1.05× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (50 ops, 50 mount items, 15 nodes; first
commit 983 µs, first frame 5,860 µs). `single_node_removal_cleans_only_released_records_independent_of_live_count`,
`nested_component_event_listeners_preserve_order_and_track_has_listeners`, and
`slot_responders_follow_retarget_and_clear_on_unplace` pin `O(released)` cleanup work, listener ordering / `has_listeners`
tracking, and slot responder retargeting/unplacing.

RichEditor code blocks, TableMap, and `Cmd+A` selection hot paths (`nsh-base` `rich_editor/{model/mod,tables/map,view/{controller,render,table}}.rs`, 2026-12-13, Linux x86_64, release, against `1958117d6`):

- **`RichEditor::inline_of` & span reuse (`render.rs`, `model/mod.rs`)**: replaced linear `tokens.iter().find` and
  `inline.iter().filter` inside the cut loop with O(T + cuts) / O(D log D + cuts) cursor/active-set sweeps; added
  ASCII fast paths to `utf16_len`, `utf16_to_byte`, `utf16_slice`, and `utf16_tokens`; replaced per-keystroke `pass`
  incrementing in `text_block` with `SpanKeys` common-prefix/common-suffix keying (preserving `SpanKey::Leaf` for
  inline leaves) and skipped empty `.app_class`/`.inline_style` reactive bindings on unmarked spans.
- **`RichEditor` `TableMap` & `Cmd+A` (`tables/map.rs`, `view/table.rs`, `view/controller.rs`)**: cached sorted
  `rects` and `col_widths` during `TableMap::compute`, making `try_find_cell`/`col_count` O(log C), `cells()` a clone,
  `column_widths_in` O(W), and `place_cells` lockstep without an intermediate `FxHashMap`; replaced `doc.resolve(pos)`
  inside `doc.nodes_between` in `focused_blocks_in` (`sync_active_blocks`) with a single recursive walk tracking
  `depth` and advancing a `by_pos` cursor.

| Workload | Before | After | Speedup |
|---|---:|---:|---:|
| `RichEditor::inline_of` 500-line code (4,000 tokens) | 8,479.2 µs | 325.3 µs | 26.1× |
| `RichEditor::inline_of` 1,000 inline decorations | 795.5 µs | 122.0 µs | 6.5× |
| `RichEditor` code block keystroke `each` + `commit` (4,000 spans) | 23,662.5 µs (4,000 created) | 2,475.1 µs (1 created) | 9.6× (4,000× spans) |
| `TableMap` 128×8 `try_find_cell` / `col_count` × 1,024 | 107.4 / 108.2 µs | 8.1 / 7.7 µs | 13.3× / 14.1× |
| `TableMap` 128×8 `cells()` / `column_widths_in` / `cells_content` | 12.6 / 48.6 / 252.1 µs | 0.5 / <0.1 / 48.2 µs | 25.2× / >1,000× / 5.2× |
| `TableMap` 128×8 `bench_table_map_keystroke` | 285.5 µs | 190.5 µs | 1.50× |
| `RichEditor` `Cmd+A` 2,000 paras (`shallowest` / `deepest` / `None`) | 114.7 / 127.9 / 58.1 µs | 25.4 / 25.5 / 30.6 µs | 4.5× / 5.0× / 1.9× |

`TextView` non-paragraph streaming boundaries and link-definition appends (`nsh-base` `text_view/markdown/incremental.rs`, 2026-12-13, Linux x86_64, release, against `1958117d6`):

- `boundary()` and `Edit::apply` previously only settled blocks after a `Paragraph`, leaving `boundary == 0` for
  alternating headings/code blocks/lists and preventing `CodePrefix`, `ListPrefix` and `TablePrefix` from activating
  when a heading precedes a long code block, list, or table. `clean_boundaries` now settles headings, closed fenced
  code blocks, tables, thematic breaks, display math and frontmatter whenever no prior blockquote in the tail has left
  container state dirty.
- `Edit::apply` now prepends link-only reference definitions before the tail when appending at EOF so unclosed fenced
  code blocks no longer swallow trailing definitions and trigger full re-parses.
- Verified across 50,000 random non-definition documents (1,175,403 incremental reads, 0 mismatches against whole parses).

| Workload (24-byte chunks) | Before | After | Speedup |
|---|---:|---:|---:|
| `heading+code 40 KB` (1,667 updates) | 7,765.1 ms (11.532 ms tail) | 19.0 ms (0.011 ms tail) | 409× / 1,048× |
| `heading+list 40 KB` (1,667 updates) | 11,453.8 ms (14.992 ms tail) | 43.5 ms (0.028 ms tail) | 263× / 535× |
| `def + heading+code 40 KB` (1,669 updates) | 7,971.5 ms (11.675 ms tail) | 169.3 ms (0.186 ms tail) | 47.1× / 62.8× |
| `a definition first, 40 KB` (`bench_streaming`) | 2,359.6 ms (1.981 ms tail) | 113.8 ms (0.108 ms tail) | 20.7× / 18.3× |
| `typical, 40 KB` (`bench_streaming`) | 72.5 ms (0.046 ms tail) | 43.3 ms (0.028 ms tail) | 1.67× |
| `heading -> 400-line code` (893 updates) | 371.5 ms (0.828 ms tail) | 10.3 ms (0.022 ms tail) | 36.1× / 37.6× |
| `heading -> 400-item list` (680 updates) | 1,013.4 ms (2.851 ms tail) | 65.7 ms (0.172 ms tail) | 15.4× / 16.6× |
| `heading -> 400-row table` (748 updates) | 2,418.8 ms (7.863 ms tail) | 69.5 ms (0.164 ms tail) | 34.8× / 47.9× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (50 ops, 50 mount items, 15 nodes; first commit 735 µs, first frame 5,025 µs).

Shared typesetting (`nsh-core` `core/mod.rs`, `text.rs`; `nsh-platform-macos` `text.rs`): equal texts in a commit
share one typesetting state, and a layout's new texts reach CoreText in one `prepare_batch` call. No timing is recorded for
the batch yet; the counts below are what the tests hold.

- `core::tests::text_2::equal_texts_in_a_commit_share_one_typesetting`: a list of 1,000 rows that all say the same prepares one
  text, not one per row.
- `core::tests::text_2::equal_texts_in_a_batch_share_one_request`: 24 texts of 3 distinct labels in one commit make one batch
  request, of 3 texts.

Encoded image disk cache (`nsh-core` `image/cache.rs`, 2026-12-10, Apple Silicon, macOS, optimized,
against `c5b3ab267`). Fresh hits validate, read and check the LRU touch window from the same open
file, parsing the header once and skipping a second path `stat`. Two-slice vectored writes pass a
single encoded metadata frame and the encoded body directly to the temporary file. The format and
eviction policy stay compatible with existing caches.

Medians of nine alternating runs using the cache implementation with local test files and no network
requests or image decoding:

| Workload | Metric | Before | After |
|---|---|---:|---:|
| 10,240 warm hits across 128 images of 46,000 B | Elapsed | 246.09 ms | 124.53 ms |
| 120 replacements of a 1 MiB image | Elapsed | 26.71 ms | 24.27 ms |
| Storing one 24 MiB image | Peak process RSS | 50.00 MiB | 25.98 MiB |

Editor direct `rows_height` and incremental `widest_row` (`nsh-base` `editor/{view,display}.rs`, 2026-12-10, Linux
x86_64, AMD Ryzen 9 7950X, release, against `79cdf201c`):

- `view::rows_height` previously called `st.content_size().height`, discarding `.width` while unconditionally running
  `display.widest_row()` across all N rows on every edit (including with `soft_wrap` on, and triggering eager
  measurement of all rows on files with `<= EAGER_ROWS` rows). `rows_height` now reads `st.display.rows_height()`
  directly.
- `DisplayMap::edited` and `DisplayMap::relayout_lines` previously cleared `self.widest` unconditionally, forcing an
  O(N) `widest_row()` scan on the next horizontal width read even when the edited line was not the widest.
  `splice_widths_and_widest` now keeps `widest` cached in O(edited rows) unless a removed row held the previous maximum
  and shrank, or the edit drops from `> EAGER_ROWS` into `<= EAGER_ROWS` (requiring eager measurement of remaining
  unmeasured rows).

`cargo test --release -p nsh-base --lib bench_rows_height_and_widest_200k -- --ignored --nocapture` (200,000-line /
7.04 MB and 15,000-line / 534 KB Rust corpora; three alternating rounds of saved baseline and optimized binaries,
min–max across rounds):

| Workload | Before | After | Speedup (median) |
|---|---:|---:|---:|
| `rows_height_cold_15k_eager` (first height query on 15k file) | 2.69–2.70 ms | 10–30 ns | >90,000× |
| `rows_height_after_edit_soft_wrap_200k` (soft-wrapped 200k file) | 168.17–168.37 µs | 20 ns | 8,417× |
| `rows_height_after_edit_unwrapped_200k` (unwrapped 200k file) | 37.52–37.70 µs | 20 ns | 1,879× |
| `rows_height_after_edit_15k_eager` (unwrapped 15k eager file) | 11.99–12.24 µs | 20 ns | 602× |
| `measure_and_widest_after_edit_200k` (60 visible rows + `content_size().width`) | 37.91–38.06 µs | 370–380 ns | 102× |
| `edit_and_widest_15k_eager` (edit non-widest line + `content_size().width`) | 31.48–31.92 µs | 19.32–19.99 µs | 1.60× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (56 ops, 50 mount items, 15 nodes; first
commit 618 µs, first frame 4,685 µs). `rows_content_height_never_measures_widths` and
`edited_keeps_widest_cached_unless_widest_row_shrinks_or_turns_eager` pin the zero-measure and exact incremental
invariants.

Editor local indentation folding (`nsh-base` `editor/{fold,state,view}.rs`, 2026-12-10, Linux x86_64, AMD Ryzen 9 7950X,
release, against `79cdf201c`):

- `folding` defaults to `true`, and every edit cleared `fold_candidates`, forcing the next frame's gutter (`gutter_row`
  / `fold_hit`) to run `fold_ranges(&self.buffer)` across the whole rope, allocate an N-line indentation vector, and
  sort all fold ranges in O(N log N). `fold::can_fold` now streams directly over rope chunks (`ForwardIndents`) to check
  only the line and the next non-blank line in O(1) without allocating; `fold_starting_at`, `fold_for`, and
  `fold_ranges_in` scan only the affected block for local fold commands (`set_fold`, `fold_recursive`,
  `unfold_recursive`); `fold_hit` reads `State::row_has_fold` without running selection/diagnostic lookups; `gutter_row`
  skips `diagnostics::line_severities` when diagnostics are empty; and `fold_candidates()` borrows `app_folds` directly
  without cloning while `fold_ranges()` streams without an N-line indentation vector.

`cargo test --release -p nsh-base --lib bench_local_folding_200k -- --ignored --nocapture` (200,000-line Rust corpus,
7.04 MB, 36,970 folds; three alternating rounds of saved baseline and optimized binaries, min–max across rounds):

| Workload (200,000 lines) | Before | After | Speedup (median) |
|---|---:|---:|---:|
| `gutter_60_rows_after_edit` (60 visible gutter rows after edit) | 7.34–7.48 ms | 15.36–15.46 µs | 481× |
| `type_and_gutter_top` / `mid` / `end` (edit + 60 gutter rows) | 7.60–7.73 / 7.51–7.60 / 7.36–7.58 ms | 258.23–260.56 / 137.90–139.60 / 21.34–21.57 µs | 29.5× / 54.6× / 348× |
| `fold_toggle_after_edit` (fold + unfold after edit) | 15.11–15.47 ms | 7.68–7.80 ms | 2.00× |
| `fold_recursive_after_edit` (recursive fold + unfold after edit) | 15.16–15.42 ms | 7.69–7.79 ms | 1.97× |
| `fold_ranges_full_200k` (control: `foldAll` / `foldLevel`) | 7.33–7.56 ms | 6.64–6.76 ms | 1.11× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (56 ops, 50 mount items, 15 nodes; first
commit 601 µs, first frame 4,574 µs). `local_fold_queries_match_full_scan_across_random_and_multichunk_texts` and
`gutter_and_local_fold_commands_do_not_scan_the_whole_file` pin exact equivalence and zero full-file scans.

macOS footprint, launch latency, idle CPU, and binary size (`nsh-platform-macos`, `nsh-platform-apple`,
`nsh-engine`, `nsh-core`, `nsh-cli`, `Cargo.toml`, 2026-12-09, Apple M3, macOS 27.2, release, against `93db6ae51`):

- **Launch & window show (`app.rs`, `window.rs`, `system.rs`, `network.rs`)**: Window Model v2's unshown host
  `NSWindow` now starts borderless with `defer: true` (`ensure_main_chrome` upgrades it only if ever shown), skipping
  AppKit's `NSThemeFrame` / Liquid Glass / WindowServer backing for an invisible window. Packaged standalone apps
  start the engine before `NSApplication::run()` so engine boot, layout, CoreText and text prerendering overlap
  `finishLaunching` (at first only those without `Info.plist` launch-link declarations; every one since #7342).
  `<Window>` opens on Batch 1 when AppKit's actual content size already matches core layout (`Showing::Waiting(1)`),
  removing an extra round-trip.
  Locale reads are cached across launch (`locale_cache`), `NSDateFormatter::dateFormatFromTemplate("j")` (~1 MB ICU
  `DateTimePatternGenerator`) is replaced with `NSUserDefaults` 12/24h overrides over `LocaleSettings::parse`, and
  `nw_path_monitor` setup defers to the next main-queue turn.
- **Text raster atlas & pure-leaf view memory (`text.rs`, `text/raster.rs`, `view.rs`, `mount.rs`, `scroll.rs`,
  `surface.rs`)**: Single-line flush-left texts reuse their measured layout when flex-stretched wider, and off-thread
  rasterization packs tight ink bounds (`CoreTextLayout::tight` + `paint_margins`) via `kCAGravityBottomLeft` +
  `contentsRect` instead of full flex-box widths. `raster::State` culls off-screen scroll/overflow descendants
  (`OFFSCREEN_MARGIN = 64.0` pt, live scroll offsets via `Surface::raster_scrolls`) and selects atlas widths from
  `[512, 1024, 2048]` with `ATLAS_STEP = 32`. `ViewKind::Text` backing layers and
  `setTranslatesAutoresizingMaskIntoConstraints(false)` (`_NSViewLayoutAux`) are now lazy, and plain default-prop
  non-`Cell` `View`s box as pure `CALayer` leaves when their parent holds only leaf children (`takes_leaves`).
- **Binary size (`Cargo.toml`, `nsh-cli`, `nsh-engine`, `nsh-core`)**: Cold/one-off crates build with
  `opt-level = "s"` (`"z"` for web) and `[profile.*.build-override] strip = "none"` (avoiding Xcode's stripped
  proc-macro linker error); `nsh_core::runtime::registries()` is gated behind `js-core`; terminal grid layout is
  behind `nsh-core`'s opt-in `terminal-layout` feature.

Measured on Apple M3 (macOS 27.2, release builds) across a dense dashboard (30 and 3,000 items) and a virtualized
list (10,000 and 1,000,000 rows), Rust (`nsh-macos-app` without JS) and packaged TSX (`nsh package --target macos`):

| App / Workload | Metric | Before | After | Delta |
|---|---|---:|---:|---:|
| Rust app | Stripped binary | 14.0 MB | 12.31 MB | -12.1% |
| Rust dashboard (30 / 3,000 items) | Footprint | 32.00 / 41.33 MB | 23.08 / 30.41 MB | -27.9% / -26.4% |
| Rust virtual list (10k / 1M rows) | Footprint | 32.95 / 48.05 MB | 23.42 / 36.02 MB | -28.9% / -25.0% |
| Rust virtual list (10k rows) | Text IOSurface / `_NSViewLayoutAux` | 5,920 KB / ~700 | 2,304 KB / 110 | -61.1% / -84% |
| Rust virtual list (10k rows) | Idle CPU / wakeups | 3.37 ms/s / 2.0/s | 0.31 ms/s / 1.0–1.3/s | -91% / -40% |
| TSX app | Stripped binary | 18.8 MB | 17.31 MB | -8.0% |
| TSX dashboard (30 / 3,000 items) | Footprint | 32.47 / 42.44 MB | 27.52 / 37.66 MB | -15.2% / -11.3% |
| TSX virtual list (10k / 1M rows) | Footprint | 33.13 / 49.03 MB | 27.33 / 42.94 MB | -17.5% / -12.4% |
| TSX virtual list (10k / 1M rows) | Window show (`window_ms`) | 276.9 / 286.8 ms | 170.5 / 210.0 ms | -38.4% / -26.8% |
| TSX virtual list (10k rows) | Text IOSurface | 5,920 KB | 1,920 KB | -67.6% |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (56 ops, 50 mount items, 15 nodes; first
commit 983 µs, first frame 4,254 µs). `python3 examples/bench/jank/jank.py --runs 3` stays within budget (startup
432 ms median `[410, 432, 468]`; animation 120 Hz, 0.42 ms p95, 8.33 ms p50/p95 gap; scroll 120 Hz, 1.56 ms p95,
8.33/8.34 ms p50/p95 gap).

Static subtree templates (`nsh-bundler` `jsx.rs`, `nsh-js` `dom.rs`, `nsh-core` `ops.rs` and `Core::apply`,
2026-12-09, Apple M3, macOS 27.2, debug `nsh test --trace`, median of 5 runs, against `340f32387`): a static view or
text subtree is one `template` per module and one `Op::CreateTemplate` per instance, its styles and props decoded once.
Mount items and nodes are unchanged; the work moves out of JS, and the core clones the decoded styles it used to
receive freshly decoded.

| App | Ops | Mount items / nodes | JS eval | First commit | First frame |
|---|---:|---:|---:|---:|---:|
| `examples/bench/StaticTs.tsx` (200 static cards) | 4,804 → 404 | 4,605 / 1,202 (same) | 12.0 → 4.8 ms | 26.5 → 27.8 ms | 39.5 → 33.7 ms |
| `examples/counter/App.tsx` | 56 → 50 | 50 / 15 (same) | 3.56 → 3.60 ms | 672 → 688 µs | 5.14 → 5.20 ms |
| `examples/bench/GridTs.tsx` | 2,415 → 2,413 | 2,218 / 405 (same) | noise | noise | noise |
| `examples/bench/RowsTs.tsx` | 1,040 (same) | 912 / 217 (same) | 5.16 → 5.17 ms | 13.3 → 13.0 ms | 19.8 → 19.7 ms |

GridTs and RowsTs have almost no static subtrees (their rows are dynamic); on this machine their timings varied by
50% between runs either way.

Batched Web DOM text measurement (`nsh-platform-web` `src/{ffi.rs,text.rs}`, `web/nsh.js`, 2026-12-09, Linux x86_64,
AMD Ryzen 9 7950X, `--profile web`, against `9e5cf94dc`):

- Every uncached English word or CJK character previously crossed WASM→JS FFI and triggered a synchronous
  `getBoundingClientRect()` browser reflow. `atomize` and `break_split` now collect unique uncached `(style, token)`
  pairs into a single `measure_text_batch` FFI call, rendered by `measureDrawnBatch` inside one contained
  `white-space: pre` container (`<div>` per style group, inline `<span>` + `<br>` per token) so all tokens measure
  in one browser layout flush. `WidthCache` is now a two-level `FxHashMap<StyleKey, FxHashMap<Box<str>, f32>>`
  (zero-allocation `&str` lookups on cache hits).

Real Chromium (`--profile web` WASM + `web/nsh.js`, 1,500 background DOM nodes, three alternating rounds, min–max ms;
every case produces byte-identical `.nsh-run` DOM layouts, net artifact size −262 B):

| Web text workload | Before (flushes) | After (flushes) | Speedup (median) |
|---|---:|---:|---:|
| `cjk_500` (500 uncached CJK chars, cold glyphs) | 39.00–42.10 ms (500) | 30.10–32.80 ms (1) | 1.34× |
| `cjk_1000` (1,000 uncached CJK chars) | 68.40–76.10 ms (1,000) | 48.70–49.10 ms (1) | 1.44× |
| `english_500w` (500 uncached English words) | 8.40–8.90 ms (500) | 4.60–6.00 ms (1) | 1.79× |
| `mixed_rich_12spans` (12 spans, 497 tokens) | 31.60–33.50 ms (492) | 23.80–30.30 ms (4) | 1.36× |
| `cjk_500_new_size` (500 CJK chars at 17 px) | 16.80–18.10 ms (501) | 13.00–13.30 ms (2) | 1.36× |
| `wide_url_240c` (240-char split URL) | 1.90–2.00 ms (39) | 1.70–1.80 ms (2) | 1.06× |
| `cached_cjk_500` (warm cache hit) | 1.00–1.10 ms (0) | 0.90–1.10 ms (0) | 1.10× |

In isolated Chromium DOM measurement on a 1,500–2,000-node page (excluding cold FreeType glyph rasterization and
WASM layout), 500 uncached English words drop from 20.3–26.5 ms to 3.1–3.9 ms (6.5–6.8×) and 500 warm CJK characters
drop from 20.8 ms to 3.7 ms (5.6×), with 0.000 px max width delta across 100 edge cases.

Batched scroll `front_sticky` across all six native platforms (`nsh-platform-{android,ios,macos,linux,windows,gpui}`,
2026-12-09, Linux x86_64, AMD Ryzen 9 7950X, release, against `9e5cf94dc`):

- Every `MountItem::Insert` into a scroll view with `S` sticky cells immediately re-raised all `S` sticky cells
  (`O(N² · S)` on batch mounts and appends). All six native backends now record dirty scroll containers during the
  batch and flush `front_sticky` once at the start of `end_batch` / after the batch loop. Windows and GPUI also
  replace per-cell `unparent` + `insert_before` with a single-pass `O(N)` `NshView::move_children_to_end`, Linux and
  macOS scan once with a stack/set membership check, and Android skips `bringToFront` when direct sticky children
  already form the exact suffix of `content`.

`xvfb-run -a cargo test --release -p nsh-platform-linux --lib scroll::tests::bench_sticky_insert_batch -- --ignored --nocapture`
and `cargo test --manifest-path crates/gpui/Cargo.toml --release -p nsh-platform-gpui --lib scroll::tests::bench_sticky_insert_batch -- --ignored --nocapture`
(three alternating rounds of saved baseline and optimized binaries, min–max ms):

| Workload (`sticky = 20`) | Before | After | Speedup (median) |
|---|---:|---:|---:|
| Linux GTK4 `mount` (1,000 / 2,000 rows) | 18.77–20.42 / 61.15–62.87 ms | 3.93–4.03 / 6.11–6.14 ms | 5.0× / 10.2× |
| Linux GTK4 `append_200` (after 1,000 / 2,000 rows) | 6.71–7.11 / 11.79–12.09 ms | 0.87–0.92 / 0.82–0.88 ms | 7.7× / 14.1× |
| GPUI `mount` (1,000 / 2,000 rows) | 9.16–9.30 / 28.54–29.87 ms | 2.30–2.59 / 2.48–2.70 ms | 3.6× / 11.0× |
| GPUI `append_200` (after 1,000 / 2,000 rows) | 3.29–3.50 / 5.75–6.26 ms | 0.46–0.56 / 0.47–0.53 ms | 7.0× / 12.0× |

Linear native placement, in-place `Core::retag` and batched bulk unmount (`nsh-core` `core/mod.rs`, `core/cull.rs`,
`core/pace.rs`, `core/layout_tree.rs`, 2026-12-08, Linux x86_64, Ryzen 9 7950X, release, against `d01542d43`). Three
tree operations scaled quadratically on large containers (`Node` stays 304 B):

- `native_before_at` / `make_culled`: `Node::ranked_children` was a sticky `bool` that never cleared, forcing every
  rank-0 append to scan `0..N` siblings whenever a container ever held a `zIndex != 0`, `position: sticky`, or built-in
  scrollbar child; `make_culled` also discarded the child's known index and rescanned `0..pos` and `pos+1..N` on every
  culled view it materialized. Non-zero-rank siblings now live in `Rare::ranked_children` (lazily ordered on ties and
  cleared when removed or reset), `Node::created_end` bounds rank-0 anchor scans, and `sync_culled_in` /
  `uncull_subtree` / `pace` pass known sibling indices and a forward anchor cursor.
- `Core::retag`: retagging a newly mounted component host from `View` to a non-root, non-inline tag (`Text`, `Image`,
  `Input`, `Canvas`, `Scroll`, `List`, etc.) unlinked and reinserted the node, shifting `parent.children` and
  `layout.children` left and right by O(N) only to land at the same index. It now updates the node and its layout
  context in place, finding its sibling index in O(1) via `Retags`'s sequential hint and lazy per-parent index map.
- `Core::unlink` / `LayoutTree::remove_child` / `LayoutTree::remove`: forward removals shifted `children` from index 0,
  while reverse removals scanned from index 0 (`position()`), making clearing N children O(N²) either way. Tail
  removals now pop in O(1), small containers search from both ends, and bulk detaches on containers with >32 children
  defer vector compaction to one O(N) `retain` pass in both `Core` and `LayoutTree`.

`cargo test --release -p nsh-core --lib core::tests::tree_2::bench_tree_hot_paths -- --ignored --nocapture`
(three alternating rounds of the saved baseline and optimized binaries, median range across rounds in µs):

| Workload (2,000 / 10,000 children) | Before | After | Speedup |
|---|---:|---:|---:|
| `native_before` append with `zIndex` sibling | 7,974.1–8,382.5 / 180,052.5–183,742.3 µs | 1,803.6–2,043.6 / 8,270.3–8,852.7 µs | 4.5× / 21× |
| `native_before` append after `zIndex` removed | 7,946.3–8,582.3 / 181,473.1–184,814.4 µs | 1,751.3–1,891.9 / 8,046.0–8,143.5 µs | 4.5× / 23× |
| `make_culled` uncull all rows | 2,516.9–2,536.9 / 73,216.0–73,979.1 µs | 206.2–208.8 / 1,345.8–1,428.4 µs | 12× / 54× |
| `retag` live siblings `View` → `Text` | 2,936.7–2,969.3 / 54,297.7–56,651.3 µs | 625.2–631.6 / 3,313.3–3,539.6 µs | 4.7× / 16× |
| `retag` culled siblings `View` → `Text` | 2,703.9–2,725.6 / 52,899.7–53,838.0 µs | 358.9–362.3 / 1,805.1–2,046.9 µs | 7.5× / 29× |
| `bulk_unmount` forward `Remove` + `Release` | 436.9–442.7 / 6,251.5–6,326.5 µs | 220.8–225.7 / 1,122.5–1,173.9 µs | 2.0× / 5.5× |
| `bulk_unmount` reverse `Remove` + `Release` | 1,066.2–1,081.0 / 20,673.8–21,003.2 µs | 256.9–259.6 / 1,306.2–1,328.2 µs | 4.1× / 16× |
| `bulk_unmount` shuffled `Remove` + `Release` | 828.6–835.9 / 13,916.4–14,393.8 µs | 305.8–312.1 / 1,762.0–1,894.9 µs | 2.7× / 8.0× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (56 ops, 50 mount items, 15 nodes; first
commit 510 µs). `native_before_matches_brute_force_across_rank_mutations`,
`appending_beside_ranked_siblings_and_unculling_stay_linear`, `retag_in_place_preserves_order_and_avoids_shifts`, and
`bulk_unmount_preserves_order_layout_spacing_and_slab_reuse` pin exact equivalence and linear scaling across mixed
`zIndex`/sticky ranks, culled rows, in-place and inline retags, and bulk detach with slab-key reuse.

Rust component host `js_children`, nested region placement, per-host region teardown and unkeyed component matching
(`core/components.rs`, `core/views.rs`, 2026-12-08, Linux x86_64, AMD Ryzen 9 7950X, release, against `9c7f23111`).
Four quadratic paths compounded when Rust components held or unmounted many children:

- Inserting into a component host scanned `js_children` via `contains`, unconditionally ran `forget_js_child`'s
  `retain` even for new children, searched for `before` from the front, and immediately cloned and published
  `js_kids` on every op (`children_each` ran once per insert/remove). `JsChildren` now keeps a `VecDeque<NodeId>`
  with a lazy `FxHashSet<NodeId>` past 16 children (O(1) membership, front/back insert/remove, and two-ended
  `before` lookup, removing only when moved), `js_kids` updates coalesce via `Components::js_kids_dirty` to once
  before each view drain / synchronous call / event, and `release_component` indexes large `content` slices.
- Nested regions (`nested == true`, e.g. `each` inside a nested Rust component) bypassed the contiguous and
  all-new fast paths and ran `nested_precedes` (a linear scan from index 0) per row in reverse order.
  `Core::place_in_nested` now shares contiguous, all-new, and tail-append fast paths plus cursor-hinted
  `nested_preceding` across `reconcile_region`, `join_nested`, and `place_fill_with`.
- `release_regions` scanned the surface-wide `Components::regions` map for `s.host == host` on every component
  unmount. Each `Instance` now tracks its own `regions: Vec<u32>` (compacted on live hosts in `forget_released`),
  making unmount touch only that host's own regions.
- `match_child` evaluated a constant-`false` predicate for `Part::Component(_)` without advancing `cursor`,
  rescanning all of `old` for every component; it now returns `None` immediately, caches missed unkeyed `(Tag, Part)`
  pairs per `match_children` pass, and indexes `Part::JsChild` via `OldKeys::find_js_child`.

`cargo test --release -p nsh-core --lib bench_host_children_and_regions -- --ignored --nocapture --test-threads=1`
(three alternating rounds of the two test binaries, min–max ms; every case keeps identical mount item counts):

| Workload | Before | After | Mount items |
|---|---:|---:|---:|
| `js_insert_box_host` (1,000, end / trailing anchor) | 1.20–1.29 / 1.26–1.45 ms | 1.15–1.18 / 1.16–1.18 ms | 3,000 |
| `js_insert_box_host` (4,000, end / trailing anchor) | 5.57–6.10 / 6.15–6.71 ms | 4.43–5.49 / 3.63–3.66 ms | 12,000 |
| `js_remove_box_host` (1,000 / 4,000, forward) | 0.31–0.35 / 4.12–4.17 ms | 0.12–0.13 / 1.06–1.07 ms | 1,000 / 4,000 |
| `js_insert_each_host` (`children_each`, 500 / 2,000) | 4.89–5.10 / 79.78–82.27 ms | 1.30–1.36 / 5.66–5.80 ms | 3,001 / 12,001 |
| `nested_each_mount` (1,000 / 4,000) | 1.72–1.77 / 10.92–11.20 ms | 1.35–1.42 / 6.69–7.29 ms | 4,009 / 16,009 |
| `nested_each_append_20x` (1,000 / 4,000) | 8.71–8.77 / 80.00–80.85 ms | 4.74–4.78 / 18.91–18.96 ms | 80 |
| `nested_content_unmount` (1,000 / 4,000) | 0.26–0.27 / 1.89–2.06 ms | 0.24–0.25 / 1.56–1.61 ms | 1,001 / 4,001 |
| `release_regions_unmount` (1,000 / 4,000, 2,000 bg regions) | 3.12–3.17 / 23.44–24.65 ms | 1.39–1.42 / 12.24–12.59 ms | 2,003 / 8,003 |
| `unkeyed_component_swap` (1,000 / 4,000) | 4.84–5.03 / 35.83–36.18 ms | 4.40–4.52 / 27.55–28.56 ms | 9,000 / 36,000 |

Headless debug `nsh test --trace` (three alternating rounds) on `<AvatarGroup limit={5}>` (`children_each`) filled
with and cleared of 1,000 items: filling went from `653.3–669.4 ms` to `71.2–75.1 ms` (7,000 ops, 44 items, 3,610
nodes both ways), and clearing went from `1,641.5–1,665.2 ms` to `7.2–8.5 ms` (4,000 ops, 19 items, 1,610 nodes both
ways). The `examples/counter/App.tsx` control (eight presses of `+1`, three alternating debug runs) keeps identical
counts (56 ops / 50 mount items / 15 nodes on open, 10–14 / 7–12 / 18–30 on each press; first commit `436–720` →
`513–568 µs`). Regression probes in `core/tests/host_children.rs` pin coalesced flushes, linear nested-region
placing/shifting, per-host region teardown, region list compaction, and zero-scan unkeyed component matching.

Cross-platform selection `reading_order`, `unit_at` and `copy_offset` (`nsh-core` `selection.rs`, `text.rs`,
`core/selection_ends.rs`, 2026-12-07, Linux x86_64, Ryzen 9 7950X, release, against `f0cfb158c`). Three hot paths
scaled quadratically or allocated whole copied strings on selection gestures and `onSelectionChange`:

- `reading_order` checked vertical stacking with an all-pairs `runs[i + 1..].iter().all(...)` loop, running
  `N(N - 1)/2` comparisons on every pointer drag, click and copy in vertically stacked documents, lists and chats
  (where non-overlapping intervals never short-circuit). It now takes a zero-allocation O(N) fast path that returns
  `None` immediately on already-ordered stacked runs or adjacent overlapping rows, and otherwise sorts by `top` in
  O(M log M) and verifies non-overlap in a single O(M) sweep (keeping the exact pairwise fallback for degenerate
  NaN/negative-height frames).
- `unit_at` recomputed `utf16_len(&line)` from byte 0 on every `continues` segment (`O(L²)`), and allocated a `String`
  and `Vec` even for single-text lines. It now tracks a running UTF-16 offset in O(L) with a zero-allocation fast path
  when `first == last`.
- `copy_offset` built `SelectionModel::ranges`, `rows`, joined `String`s and ran a second `own.text()` pass at
  `pos.offset == 0` just to count UTF-16 code units. It now streams the UTF-16 length in O(1) memory and measures
  `AttributedText` runs directly via `AttributedText::copied_utf16_len` (including `CellTexts` in
  `Core::name_selection_ends`).

`cargo test --release -p nsh-core --lib selection::tests::bench_selection_hot_paths -- --ignored --nocapture`
(three alternating rounds of the saved baseline and optimized binaries, min–max µs):

| Workload | Before | After | Speedup |
|---|---:|---:|---:|
| `reading_order` stacked in order (500 / 2,000 / 5,000 / 20,000) | 33.2–35.4 / 580.6–587.6 / 3,599.5–3,783.0 / 60,588.7–62,012.6 µs | 0.44 / 1.72–1.84 / 4.35–4.49 / 17.5–18.3 µs | 79× / 331× / 852× / 3,448× |
| `reading_order` stacked recycled (500 / 2,000 / 5,000 / 20,000) | 46.4–47.3 / 754.2–769.3 / 4,468.3–4,511.6 / 71,030.5–73,449.0 µs | 3.16–3.26 / 12.6–12.9 / 31.5–32.7 / 124.1–129.7 µs | 14× / 60× / 143× / 552× |
| `reading_order` horizontal row (500 / 2,000 / 20,000) | 0.71–0.73 / 2.52–2.68 / 22.5–23.7 µs | 0.003–0.004 µs | 240× / 851× / 7,534× |
| `unit_at` single text / 200 / 1,000 / 4,000 `continues` segments | 0.24–0.25 / 119.8–122.4 / 2,829.4–2,899.7 / 45,018.8–46,863.6 µs | 0.18–0.20 / 4.40–4.71 / 21.3–22.1 / 84.8–89.9 µs | 1.2× / 26× / 131× / 535× |
| `copy_offset` attributed ASCII start (500 / 2,000 / 5,000) | 134.5–140.0 / 541.3–585.7 / 1,424.6–1,499.4 µs | 3.84–3.98 / 17.3–17.8 / 40.2–46.5 µs | 35× / 31× / 35× |
| `copy_offset` attributed CJK+emoji start / mid (2,000) | 634.9–652.2 / 634.3–661.4 µs | 82.8–83.4 / 80.7–83.8 µs | 7.7× / 7.6× |
| `copy_offset` non-attributed fallback start / mid (2,000) | 452.4–473.8 / 457.3–460.8 µs | 249.6–251.6 / 252.9–262.9 µs | 1.8× / 1.8× |

`nsh test examples/counter/App.tsx --trace` (debug) keeps its exact counts (56 ops, 50 mount items, 15 nodes; first
commit 614 µs). `reading_order_matches_pairwise_reference_across_edge_cases`,
`unit_at_matches_across_continued_segments_and_unicode`, `copied_utf16_len_matches_copied_text` and
`copy_offset_matches_model_text_across_layouts_and_rich_texts` pin exact equivalence across degenerate frames,
continued lines, surrogate pairs, hidden runs, attachments and mixed row layouts.

Intrusive DOM child links, Rust-side `ShownData` and O(1) lazy `<Each>` rendering (`nsh-js` `dom.rs`, 2026-12-07,
Linux x86_64, Ryzen 9 7950X, release, against `5de1af80a`). Three bottlenecks compounded on long `<Each>` lists:

- `NodeData::children` was a flat `Vec<JsValue>`, so `next_sibling`, `insert_before`, and `remove_child` shifted the
  array on every removal, middle insert, or reorder (`O(N²)` to clear, reverse, or splice N rows). `NodeData` now
  uses an intrusive doubly-linked list (`parent_ptr`, `first_child`, `last_child`, `prev_sibling`, `next_sibling`)
  for strict O(1) sibling operations, safely unlinking under arbitrary QuickJS cycle-GC finalization order.
- Lazy row rendering (`render_pending`) linearly scanned `EachData::rows` twice per placeholder and `render_rows`
  bumped `version`, triggering a full reconcile of all N rows on every scroll batch. Pending placeholders now store
  their current row index on `NodeData::placeholder_row` (O(1) via `Dom::nodes`), and directly mounted `<Each>`
  placeholders swap in place in both the parent and `ShownData` without bumping `version`.
- Every `<Each>` update crossed five O(N) QuickJS Array FFI passes (`each_outputs`, `is_dynamic`, `resolve`,
  `own_items`, `set_shown`), and `each_run` allocated a per-key `Vec<usize>` without prefix/suffix fast paths.
  Dynamic inserts now store their shown nodes in Rust (`ShownData`), direct `<Each>` mounts reconcile straight from
  `EachData::rows` without building a JS Array, and `each_run` trims unchanged prefixes/suffixes (via
  `JS_IsStrictEqual`) and matches only the changed middle with reusable flat linked-list buckets.

`cargo test --release -p nsh-js --lib bench_dom_each -- --ignored --nocapture` (three alternating rounds, min–max ms):

| Workload | Before | After |
|---|---:|---:|
| Eager 10,000 rows: `update_one` (1 item, same keys) | 2.71–3.24 ms | 0.93–1.03 ms |
| Eager 10,000 rows: `append_one` / `prepend_one` | 2.57–4.88 / 2.79–4.66 ms | 0.87–1.01 / 1.22–1.42 ms |
| Eager 10,000 rows: `swap_mid` | 2.45–3.07 ms | 0.87–0.97 ms |
| Eager 10,000 rows: `reverse` | 94.40–95.49 ms | 2.67–2.94 ms |
| Eager 10,000 rows: `clear` | 15.23–16.24 ms | 6.73–9.78 ms |
| Unkeyed 10,000 rows: `update_one` / `append_one` | 1.54–1.71 / 1.40–1.71 ms | 0.63–0.79 / 0.55 ms |
| Lazy 10,000 rows: `scroll_25x20` / `clear` | 14.85–15.13 / 8.49–8.76 ms | 0.52–0.75 / 1.08–1.54 ms |
| Lazy 50,000 rows: `scroll_25x20` (`per batch`) | 81.08–82.64 ms (3.24–3.31 ms) | 0.61–0.73 ms (0.024–0.029 ms) |
| Lazy 50,000 rows: `clear` | 172.34–178.17 ms | 11.05–11.47 ms |

Headless `nsh test --trace` (release, three alternating rounds) of a 5,000-row TSX `<Each>` in a `<Scroll>` before a
footer (`perf event js`, µs; every step's ops, mount items, and nodes match identically: 35,055 ops / 35,063 items on
open; 1 / 1 on update; 7 / 9 on append; 7 / 5,010 on prepend; 5,001 / 10,003 on reverse; 20,008 / 15,008 on clear):

| Step (5,000 rows) | Before (`perf event js`) | After (`perf event js`) |
|---|---:|---:|
| `update` (1 row) | 2,663–2,745 µs | 1,097–1,246 µs |
| `append` / `prepend` | 2,029–2,291 / 2,004–2,372 µs | 1,166–1,249 / 1,185–1,229 µs |
| `reverse` | 24,081–24,961 µs | 2,007–2,392 µs |
| `clear` | 6,826–7,188 µs | 4,558–5,484 µs |

The `examples/counter/App.tsx` control keeps its exact counts (56 ops / 50 mount items / 15 nodes on open, 10 / 7 / 18
on press `+1`; first commit 93–106 → 101–109 µs), and `examples/bench/RowsTs.tsx` keeps identical mount counts across
all five initial commits (512 / 449 / 107 first commit, 800–854 → 786–879 µs). `cyclic_parent_child_tree_collects_cleanly`,
`lazy_rows_in_place_and_fallback_edge_cases`, and `each_fast_paths_key_fn_recovery_and_shared_handle` (`nsh-js`) pin
the GC, lazy-row, and `<Each>` fast-path invariants.

Culled frames kept while nothing in them is laid out anew (`core/cull.rs`, `core/mod.rs`, 2026-12-07, Linux x86_64,
AMD Ryzen 9 7950X, release, one CPU, against `9c7c67df3`): a culled view's frame (what `onLayout` and `measure()` read)
was laid out again, and its subtree's with it, whenever the frame walk reached it, which it does each time the view's
parent is laid out again. A row that grows in a long column in a scroll view (a reply streamed in, an image given its
size) laid out the frames of every culled row on each frame, nearly all of them as they were: a culled subtree now
keeps its frames as a made one does (`frames_stand`) while nothing in it is laid out anew and it moves by whole device
pixels. `cargo test --release -p nsh-core --lib bench_a_row_growing_in_a_long_scroll -- --ignored --nocapture`
(`FakeEngine`, 320 × 480, three alternating runs of the two test binaries pinned to one core), µs a frame as a row in
sight grows a point a frame:

| Rows | 1,000 | 10,000 | 50,000 |
|---|---:|---:|---:|
| At the end | 385.1–397.9 → 198.2–199.3 | 4,574.5–4,757.9 → 2,122.4–2,164.5 | 34,221.8–34,935.4 → 18,882.8–19,445.5 |
| In the middle | 383.6–401.3 → 259.4–262.1 | 4,546.9–4,739.9 → 2,850.5–3,042.6 | 33,545.6–34,343.5 → 23,217.2–23,551.9 |
| At the start | 383.2–392.5 → 316.5–321.4 | 4,331.3–4,972.5 → 3,449.4–3,656.9 | 32,953.5–33,626.6 → 27,261.6–27,491.6 |

The rows after the one that grows move, and their frames are laid out again; what such a frame still costs in
proportion to the rows is the column's own pass over them. The controls, five alternating runs pinned to one core of
an idle machine, `b96c9d601` and this change: `bench_large_document` (1.9 MB, culling on: 1,276.6–1,288.4 →
1,266.7–1,277.9 ms; off: 1,207.8–1,222.4 → 1,206.8–1,215.2 ms; the same items), `bench_row_relayout` (1.52–1.57 →
1.52–1.55 µs a commit) and `bench_each_mount`, whose scrolled frames lay nothing out again (50,000 rows in a scroll
view: 117.9–119.7 → 118.1–119.4 µs a frame). Its first mount came out 371.6–383.4 → 380.0–385.0 ms (427 mount items
both); under callgrind the whole bench runs 0.26% more instructions (15.60 → 15.64 billion), all of them in
`cull_frames_in` and `frames_stand`, about 80 a culled view it lays out (one test a view, and the two fields kept),
which is under a millisecond of that mount: the rest is where the code landed in the binary. `nsh test
examples/counter/App.tsx --trace` (debug, two sets of seven alternating runs) keeps 56 ops, 50 mount items and 15
nodes; its commit's median went 579 → 566 µs in one set and 528 → 569 µs in the other, with no culling in it (the
headless driver turns it off). `examples/bench/jank/jank.py --runs 3` on Linux under Xvfb (no display, its frame clock
at 170 Hz), three alternating sets against `b96c9d601`: startup 317–321 → 317–319 ms, scroll frame p95 0.98–1.07 →
0.96–1.06 ms, gap p95 6.15–6.20 → 6.10–6.15 ms, no frame over one refresh either way; its `List` is not culled, so
this covers the frame walk the two share.
`culled_rows_keep_their_frames_while_a_row_after_them_grows` keeps the culled frames
laid out as a row grows from growing with the rows (19,800 for 1,000 rows and 79,800 for 4,000 before), and
`culled_frames_kept_are_those_a_new_layout_gives` holds the frames kept to those a new layout gives. It also found
culled views placed absolutely further up keeping their frames as the made view around them moved: culled views did
not note it (`Node::escapes`), so the made view's subtree was passed over.

An `each` mounted in time linear in its rows (`core/views.rs`, `nsh-js` `dom.rs`, 2026-12-04, macOS arm64, release,
against `7d33c400b`). Mounting n rows cost n² in two places:

- A Rust `each`'s region placed its new nodes from the last, each before the one placed last: every insert moved every
  row placed so far. New nodes now go in order before the anchor.
- The renderer looked for the node it inserts before among the parent's children from the front. Rows go before what
  follows them, near the end, so it now looks from both ends.

`cargo test --release -p nsh-core --lib bench_each_mount -- --ignored --nocapture` (`FakeEngine`, three alternating
runs), ms for the first mount:

| Rows of an `each` | 1,000 | 10,000 | 50,000 |
|---|---:|---:|---:|
| In a view | 4.1–13.8 → 4.7–14.5 | 52.5–55.0 → 47.1–58.6 | 506.9–511.4 → 249.2–306.5 |
| In a scroll view | 4.3–5.0 → 4.1–4.6 | 56.5–58.7 → 47.9–51.8 | 506.4–524.4 → 259.7–270.4 |

A TSX `<Each>` of texts between two texts in a scroll view, `nsh test --trace` (release, headless, three alternating
runs), ms for the first frame, with the JS evaluation in it:

| Rows | 20,000 | 80,000 |
|---|---:|---:|
| First frame | 131.8–135.3 → 69.2–74.9 | 1,340.5–1,347.9 → 334.1–341.5 |
| JS evaluation | 91.3–93.9 → 28.9–33.9 | 1,154.7–1,165.3 → 150.2–160.0 |

`examples/counter` and `examples/bench/RowsTs.tsx` keep their counts (56 ops and 50 mount items; 1,040 ops and 915 mount
items).

A scrolled frame's work bounded by what is near the viewport (`core/cull.rs`, `core/overlay.rs`, 2026-12-04, macOS
arm64, release, against `9d574fccd`, the entry below): what a scrolled frame cost still grew with the rows, in three
ways. Culling looked at every row of a long column for the few near the viewport; it now notes a column whose children
are one below the other (`Column`: their tops, bottoms and which are made, kept while no op, layout or frame changes
them) and looks at those within reach of the viewport and the made ones, found by binary search. Each view made
marked every overlay dirty, so with a hint each, every frame worked out every hint's host; a view made or given up now
queues the overlays in it alone (`queued`), and what listens, keeps rows or orders Tab looks at the overlays in the
view (`near`), not at all of them. And a row holding a hint not shown was never given up (an overlay counted as a view
to keep, shown or not), so the made rows grew as the scroll went on. The same bench and setup as below, µs a scrolled
frame; the first mount and its 427 mount items are unchanged:

| Rows of an `each` | 1,000 | 10,000 | 50,000 |
|---|---:|---:|---:|
| In a scroll view | 19.9–20.7 → 8.8–9.1 | 174.7–182.5 → 22.1–22.5 | 1,176.3–1,260.4 → 81.7–83.0 |
| With a hint each | 58.1–61.4 → 10.9–11.0 | 1,056.6–1,366.0 → 25.3–26.0 | 20,896.4–21,225.5 → 125.8–177.8 |

`examples/counter` and `examples/bench/RowsTs.tsx` scrolled 3,000 pt and back keep their counts (56 ops, 50 mount
items; 1,040 ops, 915 mount items). `examples/bench/jank/jank.py --runs 3` on macOS: startup 701 → 698 ms, scroll
frame p95 1.25 → 1.38 ms, gap p95 8.33 ms either way, no frame over budget.

Text a scroll view makes measured as it was estimated (`core/cull.rs`, `core/layout_tree.rs`, `text.rs`, 2026-12-04,
macOS arm64, release, against `7d33c400b`): a text culled far from the viewport is estimated, and when a scroll made
it, it was measured for real and its node marked dirty, unconditionally; nearly every scrolled frame made a row, so
nearly every frame laid the whole column out again, all its rows through Taffy's flexbox. Two changes let the real
measurement leave the layout standing: an estimated line is as high as the engine sets a line of the text's style
(measured once a style, on one character), so a text whose lines are as many as estimated is estimated at its real
height; and a made text goes through `measures_as_before` like a changed one, which now also takes an answer whose
scrollable overflow alone changed, inside the leaf's box, for the same (`answers_alike`: a box adds its overflow to
its parent's only where it leaves the box). Content culling is on for iOS and Linux; headless tests and the test
drivers turn it off. `cargo test --release -p nsh-core --lib bench_each_mount -- --ignored --nocapture` (`FakeEngine`,
320 × 480, three alternating runs of the two test binaries), µs a scrolled frame (20 points, 200 frames), with the
mount items of the first commit:

| Rows of an `each` | 1,000 | 10,000 | 50,000 | Mount items |
|---|---:|---:|---:|---:|
| In a scroll view | 214.2–221.9 → 19.6–20.5 | 3,392.7–5,109.3 → 174.8–183.1 | 37,252.9–40,606.0 → 1,072.5–1,240.1 | 520–548 → 427 |
| With a hint each | 267.3–272.2 → 60.2–63.7 | 9,276.8–9,709.7 → 984.7–1,644.5 | 73,180.2–74,796.2 → 19,820.0–21,530.4 | 520–548 → 427 |

The first mount is unchanged (50,000 rows: 505.1–517.6 → 501.1–509.2 ms). What a scrolled frame still cost grew with
the rows (the entry above).

Work counts a test holds to numbers (`WorkCounts`, `core/mod.rs`, `core/layout_tree.rs`, `text.rs`, 2026-12-03, macOS
arm64, against `7d33c400b`): the core counts the ops it applies, its commits and their mount items, the layouts it
computes rather than takes from a cache and the texts the text engine measures, an add each, always on, for
`app.workCounts()`. Release `nsh-core` benches, five alternating runs of the two test binaries: `bench_row_relayout`
1.14–1.52 → 1.17–1.31 µs a commit, `bench_measure_list_row` 8 / 8–19 → 8–9 / 8–10 ns (settled / in flight, medians),
`bench_each_mount` within its run-to-run spread (50,000 rows mounted: 508–577 → 507–595 ms). `nsh test
examples/counter/App.tsx --trace` (debug, seven alternating runs): 56 ops, 50 mount items and 15 nodes both, the commit
410–673 µs (median 466) before and 382–725 µs (median 415) after; `examples/bench/RowsTs.tsx` scrolled 3,000 pt down
and back: 1,040 ops and 915 mount items both, its commits 5,298–6,112 µs (median 5,877) before and 5,266–6,180 µs
(median 5,858) after.

Remembered page origins (`core/measure.rs`, 2026-12-09, macOS arm64, release, against `340f32387`): `Core::measure`
(`ref.measure()`, passed presses and hovers, overlay anchors, caret and selection `pageBounds`) walked up every
ancestor of the view and again to the root for `in_tree`, for each call. The nodes now remember each node's way to
its page (an offset and the zoom scale) for an epoch that every mutable borrow of the node slab and every native
header change moves on, so a measurement reads its parent's and the first one under an ancestor pays for the walk.
Release `nsh-core` benches, medians: `bench_measure_list_row` 14 / 23 → 4 / 4 ns (settled / in flight), the new
`bench_measure_deep_tree` (200 leaves under 40 nested views, starting cold each round) 49.1 → 2.3 µs. `nsh test
examples/counter/App.tsx --trace` (debug): 56 ops, 50 mount items and 15 nodes, as before; the commit 585 µs.

The home of an app's declared windows appears at once (`nsh-js` `window.rs`, 2026-12-04, macOS arm64, release, against
`a935597e0`): a TSX app root that declares `<Window>` scenes keeps the implicit first window's
node, unopened, in the app root as their home. It is a `modal` node with a dialog's default `animation` (`slide`), so
the macOS host presented it over the main window, which never shows, with a slide of about 300 ms; its `onShow` came
after it, and the test agent, waiting for the platform's animations to end, counted it in the launch. The home now
appears at once (`animation: "none"`); the window the app declared already showed with its first frame, 22 ms after it
opened. `examples/bench/jank/jank.py --runs 3`, two alternating sets of this change's binaries and the same tree
without it (the first run of a set is a cold start):

| | Startup (ms) | Scroll frame p95 (ms) | Gap p95 (ms) |
|---|---:|---:|---:|
| Before | 690, 703 (runs 673–727) | 1.43, 1.49 | 8.33 |
| After | **412, 440** (runs 392–440) | 1.28, 1.37 | 8.33 |

The jank app's first commit on macOS has one op more (463 → 464, the home's `animation`), the same 431 mount items;
`examples/counter` keeps its 56 ops and 50 mount items.

Layouts cached without the sides of the parent's size they do not read (`core/layout_tree.rs`, 2026-12-03, Linux
x86_64, AMD Ryzen 9 7950X, release, one CPU, against `de5c273e2`): Taffy keys a node's final layout by its parent's
size, so every row of a column whose height changed missed its cache and was laid out from scratch. A scroll view
changes its column's height in nearly every scrolled frame that makes a text, which it measures for real then (an
estimate stood for it while it was culled): with 1,600 rows such a frame laid out about 1,450 rows again, all but a
handful differing from their cached layouts in their parent's height alone. The key now leaves out the sides of the
parent's size a node's style reads nothing against (`reads_parent`); the node is still laid out with all of it.
`cargo test --release -p nsh-core --lib bench_each_mount -- --ignored --nocapture` (`FakeEngine`, 320 × 480, three
alternating runs of the two test binaries pinned to one core), µs a scrolled frame (20 points, 200 frames):

| Rows of an `each` | 1,000 | 10,000 | 50,000 |
|---|---:|---:|---:|
| In a scroll view | 624.5–639.4 → 391.6–394.5 | 8,907.5–10,068.3 → 6,446.4–6,782.2 | 59,232.8–61,548.8 → 40,818.1–43,620.1 |
| In a scroll view, a hint overlay in each row | 658.7–698.3 → 425.1–440.9 | 13,161.8–13,962.8 → 9,055.9–9,436.8 | 81,557.5–84,151.3 → 56,561.5–57,759.8 |

First mounts and their mount items are unchanged (50,000 rows in a scroll view: 584.8–626.7 ms before, 571.5–602.5
ms after, 520 items), as are `bench_large_document` (1.9 MB, culling on: 1,496.4–1,515.4 → 1,498.1–1,504.7 ms;
off: 1,312.9–1,357.3 → 1,310.9–1,328.2 ms; the same items), `bench_row_relayout` (1.41–1.72 → 1.45–1.62 µs a
commit) and the counter (`nsh test examples/counter/App.tsx --trace`, debug, three alternating runs: 56 ops, 50
mount items and 15 nodes, the commit 567–711 µs before and 582–685 µs after). What a scrolled frame still costs in proportion to the rows is the column's own pass over them and the
frames of the culled ones (`cull_frames_in`). `rows_keep_their_layouts_as_their_column_grows` keeps the layouts
computed as a row grows from growing with the rows (105 for 100 rows and 405 for 400 before), and
`layouts_follow_the_parent_sizes_their_percentages_read` keeps percentage heights, minimums, maximums and padding
following the parent's size.

Table edits in a RichEditor walk only their table (`rich_editor/view/controller.rs`, 2026-12-03, Apple Silicon,
release, against `496a76b0e`): a table inside the edit range no longer forces the whole document to be walked.
The changed top-level span is walked as before; table entries are spliced in document order from the tables the
walk records, replacing the entries whose positions lay in the pre-edit span; inconsistent positions still
walk the whole document, as does any multi-block change touching a table; only single top-level blocks edited
in place take the table incremental path. In `cargo test -p nsh-base --release bench_table_sync -- --ignored --nocapture
--test-threads=1` the timings are the first edit's `sync_blocks` call alone, not a complete UI round trip. In an
80-section document (20 rounds, typing one character in one table), the edit walked 1,920 blocks and took
88.616 µs before; it now walks 19 blocks and takes 4.920–5.902 µs in warm runs. Typing in an ordinary paragraph
between the tables is the control: 1 block, 2.231–2.354 µs. When the whole document is one 128×8 table there is
no unchanged top-level block to keep, so synchronization falls back before collecting the old subtree; measured
alternately with a direct full walk, both walk 2,049 blocks and overlap within noise (`sync_blocks`
80.066–89.206 µs, direct full walk 79.297–88.549 µs). The regression tests compare the positions, block and
table trees, table holders, text order, atoms and next ids with a full walk after typing, splitting, deleting,
inserting, removing and spanning tables, including boxed and nested tables and enough size-changing edits to
flush the lazy position shifts.

A long RichEditor document's window (`rich_editor/view/render.rs`, `doc_blocks`, 2026-12-02, Apple Silicon,
against `96838c858`): past 300 top-level blocks the view mounts the blocks near the viewport, a window computed from
every top-level block's last frame. It was computed again on every `layout_rev`, which every frame and text line of
every block moves, a table's cells and their paragraphs included, so a scroll that mounted a few tables recomputed it
for each of their cells. It now follows `doc_frames_rev`, which only top-level blocks' frames move.
`examples/bench/RichEditorWideTables.tsx` (130 sections, about 1,200 blocks) on the web, headless Chrome, 40 wheel
steps of 1,500 pt 16 ms apart, the web profile without stripping, three runs each:

| Tables | Before: long tasks (total) | Before: frame gap p95 | After: long tasks (total) | After: frame gap p95 |
|---|---:|---:|---:|---:|
| `fullWidth` | 19–28 (1,159–1,664 ms) | 68–71 ms | 9–12 (526–711 ms) | 59–62 ms |
| not `fullWidth` | 5–7 (321–441 ms) | 55–57 ms | 4–5 (241–314 ms) | 50–51 ms |

Screenshots after the scroll settles, at five offsets with and without `fullWidth`, are identical before and after.
On macOS (`nsh test --target macos --fps`, debug, scrolling the bench by 3,000 pt for 6 s, before and after
alternated three times each), the js time of a commit that mounts new blocks went from 25–43 ms to 9–13 ms; the
core's time per commit (21–54 ms) and the main thread's frames did not change. `examples/bench/jank/jank.py`, which
has no RichEditor, measured the same before and after (startup 668–681 ms, scroll frame p95 4.1–4.6 ms).
The first commit (`echo 'await app.wait(100)' | nsh test examples/bench/RichEditorWideTables.tsx --trace`, debug,
three runs each): 201–225 ms (list js 52–57 ms) before, 158–189 ms (list js 19–21 ms) after, both 15,369 mount items
and 975 nodes. `a_long_document_is_as_high_before_it_scrolls_as_after` keeps the window following the top-level
frames as they are first measured, and `a_long_document_of_tables_mounts_the_blocks_scrolled_to` keeps it following
the scroll.

RichEditor scroll geometry and navigation (#3951, 2026-12-07, Linux x86-64, Ryzen 7 7800X3D, debug, against
`b96c9d601`). The window takes top-level frames together after layout so estimates use frames from the same layout.
`nsh test examples/bench/RichEditorLongDocument.tsx --trace` with a 3,000-point scroll, three alternating runs each,
put the first commit at 185.7–192.8 → 199.0–199.4 ms and 7,912 → 7,913 mount items. The slowest commit after
the first went from 26.5–27.7 to 22.9–23.0 ms. Those commits sent 1,983–1,993 mount items in total before the
change and 1,986 after. The counter keeps its 50 mount items. `examples/bench/jank/jank.py --runs 3` under Xvfb
passed before and after. Median startup was 377 → 365 ms, scroll frame p95 was 2.05 → 2.15 ms, and scroll gap p95
was 17.12 → 17.09 ms.

The review revision preserved mount counts against the first PR head (`ee02d06`) in three alternating runs of
the same trace, with 7,913 mount items on the first commit and 1,986 in the rest. First commits were
206.7–243.9 → 207.6–219.0 ms and the slowest later commits were 24.8–25.5 → 24.6–25.9 ms. Both Xvfb jank runs
passed with 377 ms median startup. Scroll frame p95 was 2.20 → 2.23 ms and scroll gap p95 was 17.42 → 17.10 ms.

Overlay and hint synchronization skipped while unchanged (`core/overlay.rs`, `core/mod.rs`, 2026-12-02,
macOS arm64, Apple M5, release, against `9d56d2a7`): every commit worked every overlay's host and in-view state out
again (precomputing each overlay's depth once before the stable depth ordering), then rebuilt, sorted, deduplicated
and rewatched the overlay and hint listener lists. The tree, kind, configuration, hint and visibility changes those
states are built from now only set two O(1) flags; inserting, moving or releasing a large subtree never scans that
subtree once per node. A commit that raised a flag runs one pass over the overlays: depths are precomputed once,
the stable ordering puts outer overlays before inner ones, and the listener lists are rebuilt only when their inputs
changed. Commits that raised neither flag skip both passes in O(1), and a count of shown overlays skips the placement
pass when none are shown. `bench_hint_overlays_per_commit` (`core/tests/events.rs`, release, the best of five rounds of 200
commits that change nothing, tooltips twelve views deep):

| Tooltips | Desktop before | Desktop after | Phone before | Phone after |
|---:|---:|---:|---:|---:|
| 250 | 13.191 µs | 0.239 µs | 11.726 µs | 0.241 µs |
| 1,000 | 64.911 µs | 1.721 µs | 53.469 µs | 1.731 µs |
| 2,000 | 141.652 µs | 4.032 µs | 129.513 µs | 3.896 µs |
| 4,000 | 308.486 µs | 8.330 µs | 283.148 µs | 8.577 µs |

`bench_overlay_tree_mount_and_move` (`core/tests/overlays.rs`, release, the best of five; one unrelated tooltip, rows six
views deep, the move one commit reinserting every row under another parent):

| Rows | Mount before | Mount after | Move before | Move after |
|---:|---:|---:|---:|---:|
| 2,000 | 8.382 ms | 8.432 ms | 1.221 ms | 1.290 ms |
| 4,000 | 15.653 ms | 15.924 ms | 3.468 ms | 3.400 ms |

`a_late_created_explicit_hint_anchor_starts_listening`, `an_off_tree_hint_sharing_an_anchor_takes_no_hover` and
`hiding_the_last_anchored_overlay_clears_its_native_anchor` pin the listener, in-view and native-anchor cases.

Strict fenced code blocks read in line fragments (`text_view/markdown/incremental.rs`, 2026-12-03, Apple Silicon,
release, other Rust work on the machine): a strict top-level fenced code block reuses its completed, newline-
terminated literal lines while it streams. The opening line is still parsed by markdown-rs once, so information
and meta strings, character references, the `math` fence conversion and declarative language extensions are the
general converter's. Tab-expanded indentation, byte-order marks, private preprocessing characters and anything
but blank lines after the closer fall back to the general parser, as does every plugin. In three repeats of
`cargo test --release -p nsh-base --lib bench_long_texts -- --ignored --nocapture --test-threads=1`,
`one code block, 20,000 lines` read in parts without a plugin took 3.9, 3.8 and 4.6 ms after (80.2, 81.7 and
81.4 ms before; medians 3.9 and 81.4 ms). One parse took 80.5, 75.0 and 90.9 ms after (78.4, 79.2 and 77.8 ms
before), the same work within load noise. With a plugin the block still reads from its start: 82.0, 76.4 and
87.7 ms after (80.1, 79.5 and 84.4 ms before). In three repeats of
`cargo test --release -p nsh-base --lib bench_streaming -- --ignored --nocapture --test-threads=1`, the
400-line code reply's kept parse was 9.2 / 0.019, 9.3 / 0.021 and 11.3 / 0.023 ms total over the stream /
average of the last ten updates after (168.2 / 0.462, 158.4 / 0.355 and 166.3 / 0.366 ms before; medians
9.3 / 0.021 and 166.3 / 0.366 ms). Reading both memos with it added nothing measurable: 9.2 / 0.019,
9.3 / 0.021 and 11.4 / 0.023 ms. The probe that finds a large strict block behind blank lines skips blocks
already closed before it: `short code, then 20,000 rows` reads in parts in 140.3 ms, the pure table's
145.5 ms (one parse 10222.7 ms).

Strict pipe tables read in row fragments (`text_view/markdown/incremental.rs`, 2026-12-02, Apple Silicon,
release, other Rust work on the machine): a strict top-level GFM pipe table (unindented, every body line starts
with `|`, no other block after it, no `$` or private preprocessing characters, no plugins) is parsed in newline-
aligned fragments of at most 128 rows and about 8 KB, each with the same header and delimiter and still by
markdown-rs. Completed rows are reused while the table streams; anything outside the strict shape falls back to
the general parser. In `cargo test --release -p nsh-base --lib bench_long_texts -- --ignored --nocapture
--test-threads=1`, `one table, 20,000 rows` read in parts without a plugin went from 9918.5 ms to 157.4 ms
(one parse was 9915.0 ms before and 10431.2 ms after, the same work within load noise). With a plugin the table
still reads from its start, 9904.0 → 10611.7 ms, because plugins are shown the whole source and positions in it.
Sections, typical replies, the list and the code block stayed within their run-to-run spread. In three repeats
of `cargo test --release -p nsh-base --lib bench_streaming -- --ignored --nocapture --test-threads=1`, the
400-row table's kept parse was 54.5 / 0.127, 51.8 / 0.125 and 54.8 / 0.154 ms total over the stream / average of
the last ten updates (57.8 / 0.170 before); kept parse and both memos were 56.8 / 0.134, 54.1 / 0.131 and
57.1 / 0.161 ms (60.3 / 0.182 before).

Rust styles hashed by their values (`style.rs`, 2026-11-30, Linux x86_64, Ryzen 9 7950X, release, against
`0a68d7456`): a Rust element's static styles lower once into the rules the core keeps by those styles
(`Components::lowered`), but a style's hash took the value of only 9 of the 65 kinds (`PropertyValue::hash`): not
lengths, font sizes, line heights or keywords. Elements whose styles differ only there, as a chart's bars or a table's
measured columns do, all hashed alike, so each lookup compared the style with every one cached before it (up to
4,096). Every kind now hashes its value: floats as `OrderedFloat`s, taffy's lengths by the bits they compare by, lists
by their length. `bench_bars_of_their_own_widths` (`core/tests/own_widths.rs`, the best of five mounts of `n` views each
`w(px(1 + i))`, the first commit included):

| Bars | Before | After |
|---:|---:|---:|
| 250 | 0.64 ms | 0.31 ms |
| 1,000 | 6.5 ms | 1.4 ms |
| 2,000 | 24.4 ms | 2.8 ms |
| 4,000 | 96.3 ms | 5.8 ms |

The table alone, 4,096 styles `w(px(i))` in an `FxHashMap` (the best of five): inserting them took 45.4 ms and now
0.32 ms, looking each up 45.3 ms and now 0.04 ms; styles that differ in opacity, a value hashed before, take 0.33 /
0.04 ms with both versions. `styles_that_differ_in_a_value_hash_apart` (`element/style.rs`) keeps lengths and
keywords hashing apart. The counter control (eight presses of `+1`, fifteen alternating debug runs), whose TSX styles
never reach the hash, keeps 9 commits, 148 ops, 128 mount items and 30 nodes; its summed commit times overlap (median
1,806 / 1,892 µs, ranges 1,734–1,920 / 1,734–1,972 µs).

Overlay watches compared in one pass (`core/overlay.rs`, 2026-11-29, Linux x86_64, Ryzen 9 7950X, against
`7e3cf5479`): every commit tells which nodes start and stop listening for the overlays (`Core::rewatch`), and on a
desktop that list holds the anchor of every hint in the view, one per link of a `TextView` or a `Link`. Each node of
the old list was searched for in the new one and each of the new in the old, so a commit that changed nothing still
compared every anchor with every other. Both lists are sorted, and are now walked side by side.
`bench_hint_overlays_per_commit` (`core/tests/events.rs`, release, the best of five rounds of 200 commits that change
nothing, tooltips twelve views deep):

| Tooltips | Desktop before | Desktop after | Phone (no anchor listens), both |
|---:|---:|---:|---:|
| 250 | 31 µs | 18 µs | 16 µs |
| 1,000 | 274 µs | 78 µs | 72 µs |
| 2,000 | 944 µs | 176 µs | 163–164 µs |
| 4,000 | 3,365 µs | 410 µs | 338–344 µs |

`examples/bench/link-hints` (2,000 Markdown links in a `TextView`, opened on Linux, eight presses of a counter beside
them; debug, five alternating runs of each version): a press's commit went from 61.4 ms (61.0–63.7) to 3.9 ms
(3.7–4.9), the median of the 40. The mount (8,033 items, 21,008 nodes, 588 ms) and each press's one item are the same.
`hint_anchors_are_looked_at_once_a_commit` keeps the anchors looked at in step with the links (320,598 and 5,122,398
for 400 and 1,600 before, sixteen times). What remains grows with the hints too: every commit still works out which
overlays are in the view, walking the views around each. The counter control (eight presses of `+1`, five alternating
debug runs) keeps 9 commits, 148 ops, 128 mount items and 30 nodes; its summed commit times stay within their
run-to-run spread (median 1,732 / 1,743 µs).

Queued computations run without an ancestor list (`reactive.rs`, 2026-11-28, Linux x86_64, Ryzen 9 7950X, release,
against `25b304afe`): every computation run from the queue (`run_top`) allocated a list holding itself before looking
for stale owners to run first, which it almost never finds. The list now holds only those owners and the computation
runs after them, so it no longer allocates for each effect a write reruns. `bench_reactive_updates`
(`reactive/tests.rs`), the median of ten alternating runs of each version pinned to one idle core, ns per write:

| Effects reading the signal | Before | After |
|---:|---:|---:|
| 1 | 39 | 36 |
| 32 | 979 | 888 |
| 1,024 | 30,776 | 28,034 |

`stale_owners_run_before_a_child_queued_first` keeps the order owners run in. The counter control (eight presses of
`+1`, ten alternating debug runs) keeps 9 commits, 148 ops, 128 mount items and 30 nodes; its summed commit times stay
within their run-to-run spread (median 2,055 / 2,143 µs).

Resolved class styles cached and style records shared (`core/classes.rs`, `core/mod.rs`, `core/layout_tree.rs`,
`core/components.rs`, `tailwind/mod.rs`, `tailwind/utilities.rs`, 2026-11-25, macOS arm64, Apple M5, release against
`main` at `b729299a0`): every restyle unconditionally cloned `Style` (~900 B) for TUI resting fills, zero-initialized
a ~700 B `Parts` builder and ran three rule passes in `ClassList::apply_with`, scanned rules redundantly for
`currentColor`, missed layout/style sharing across repeated `Rc<ClassList>`s once `LayoutTree`'s 4-entry window
overflowed, and cloned `unstyled_layout()` on every node creation. `ClassList` now records `rule_flags` (`add`) to
skip empty passes and `Parts` allocation, `Core::resolved_styles` (4,096-entry per-`Core` cache normalized to
`ClassList::deps()`, including inherited `currentColor`) caches resolved outputs sharing `Rc<taffy::Style>`,
`Rc<ViewStyle>`, `Rc<TextStyle>`, `Rc<PaintStyle>`, and `Rc<ClassProps>`, `Core::create` shares `LayoutTree::default_style`,
and `Components::apply_styles` reuses `merge_user`. `resolved_class_style_cache_matches_uncached_resolution` and
`repeated_classes_share_resolved_styles_and_layout_records` pin exact mount-item/style equivalence and sharing; every
workload below keeps identical ops, mount items, and nodes (five alternating rounds except `bench_large_document` and
headless `PositionalClasses`, three alternating rounds):

| Benchmark | Metric | Before | After |
|---|---|---:|---:|
| `nsh-core` `bench_restyle_colors` | 900 boxes min / median | 364–367 / 371–383 µs | 128–133 / 137–140 µs |
| `nsh-core` `bench_tailwind_class_mount` | Repeated 10,000 views median | 13.31 ms (12.79–23.66) | 7.42 ms (7.17–7.52) |
| `nsh-core` `bench_tailwind_class_mount` | Dark toggle 5,000 views median | 0.39 ms/toggle | 0.09 ms/toggle |
| `nsh-core` `bench_tailwind_class_mount` (0% hit control) | Unique 10,000 views median | 31.27 ms (30.69–44.23) | 28.18 ms (27.99–38.89) |
| `nsh-core` `bench_row_relayout` (control) | Median per commit | 803 ns | 797 ns |
| `nsh-engine` `GridTs.tsx` | First frame core min | 612.6–618.3 µs | 455.6–461.5 µs |
| `nsh-engine` `GridRust.tsx` | First frame core min | 934.3–956.0 µs | 801.8–836.0 µs |
| `nsh-engine` `RowsTs.tsx` / `RowsRust.tsx` | First frame core min | 117.0–118.5 / 138.2–140.2 µs | 102.6–109.8 / 125.3–127.4 µs |
| `nsh-base` `bench_large_document` (1.9 MB, 34,326 blocks) | Mount culling off / on | 789.1–800.7 / 735.9–767.4 ms | 637.4–644.9 / 653.3–670.2 ms |
| `examples/bench/PositionalClasses.tsx` (release `--trace`) | First commit median (range) | 1,918 µs (1,563–2,314) | 954 µs (823–1,225) |

The debug `examples/counter/App.tsx --trace` control keeps 56 ops, 50 mount items, and 15 nodes with every mount item identical (`Node` record stays at 600 B).

List row offsets rebuilt without a copy of the rows (`core/list.rs`, `fenwick.rs`, 2026-11-28, Linux x86_64, Ryzen 9
7950X, release, against `25b304afe`): `rebuild_offsets` collected every row's size into a `Vec` and then built the
Fenwick tree in a second one, and an empty list still allocated the tree's leading zero. The row sizes now go straight
into `Fenwick::from_sizes`, which builds the empty tree (`Fenwick::default()`, what `ListState::new` starts with) for
no rows. `bench_list_rebuild_offsets` (`core/list.rs`, measured and estimated heights, both gaps and a partial last row
checked against every prefix), the median of ten alternating runs of each version pinned to one idle core, ns per
rebuild:

| Rows × columns | Before | After |
|---|---:|---:|
| 0 × 1 | 6 | 2 |
| 8 × 1 / 8 × 3 | 29 / 37 | 19 / 27 |
| 1,024 × 1 / 1,024 × 3 | 2,413 / 3,526 | 1,806 / 2,912 |
| 65,536 × 1 / 65,536 × 3 | 153,120 / 223,930 | 115,542 / 186,131 |

`examples/bench/RowsTs.tsx --trace` (open, scroll 3,000 pt down and back, ten alternating debug runs) keeps 1,344 ops,
1,453 mount items and 222 nodes; its first commit stays within its run-to-run spread (median 3,370 / 3,382 µs).

List estimate changes in place (`core/list.rs`, 2026-12-10, macOS arm64, release with LTO off and 16 codegen units,
medians of three alternating runs against the same tree rebuilding): `estimatedItemSize` changing rebuilt the sparse
row index from every measured item. Offsets of unmeasured rows follow the estimate with nothing stored, and a measured
row keeps its size, so in a list of one column each stored delta now moves by what the estimate did. Lists with a row
measured at the old estimate (which has no delta to move) and lists of several columns still rebuild. What scrolling
reads is the same code (`bench_list_set_estimated`, `bench_list_offset_queries` and `list_costs`; every 11th item
unmeasured):

| Benchmark | Rows × columns | Before | After |
|---|---|---:|---:|
| `set_estimated`, no row measured at the estimate | 65,536 × 1 | 741.9 µs | 39.3 µs |
| `set_estimated`, some rows measured at it | 65,536 × 1 | 742.3 µs | 744.2 µs |
| `set_estimated`, no row measured at it | 65,536 × 3 | 2,266.9 µs | 2,285.7 µs |
| `row_prefix` + `find_row` | 65,536 × 3 | 386.5 ns | 385.8 ns |
| `row_prefix` + `find_row`, every row at the estimate | 65,536 × 1 | 56.4 ns | 56.4 ns |
| `list_costs` scroll frame | 100,000 × 1 | 951 ns | 945 ns |

Sibling position classes looked at once per parent (`core/classes.rs`, 2026-11-23, macOS arm64, release, the change on
`cc19b8b38` against `main` at `2c17143e7`): every child inserted or removed ran `positions_changed` over all of its
siblings at once (cloning the list and counting them), so mounting N rows with `odd:` or `last:` classes looked at
N²/2 siblings, although only the rows whose bits moved were restyled (the 2026-11-15 change below). A parent whose
children move is now queued once and its children's positions looked at before the next flush (`flush_positions`, once
a commit round's components rendered and at each flush), and restyling a row (its hover, its press) takes the bits it
was last styled at while its siblings did not move (`known_position`) instead of counting them. Headless
`nsh test --trace` of an `<Each>` of rows with `odd:bg-neutral-100 last:border-b-0 border-b`, the first commit, three
alternating rounds (the same rows without the positional classes are the control, untouched by this change and by the
commits between the two bases); every mount item is the same:

| Rows | Before | After | Without positional classes |
|---:|---:|---:|---:|
| 1,000 | 6.7–8.9 ms | 4.5–5.8 ms | 4.2–4.7 ms |
| 4,000 | 53–57 ms | 19–21 ms | 17–21 ms |
| 8,000 | 174–184 ms | 43–50 ms | 36–42 ms |

`positions_are_looked_at_once_per_parent_as_rows_mount` keeps the siblings looked at in step with the rows (80,200 and
1,280,800 for 400 and 1,600 rows before, sixteen times).

RichEditor inline node views kept across edits (2026-12-01, macOS arm64, Mac mini, debug CLI and host built from
`5e4d55ba8` and from the change, headless `nsh test examples/bench/RichEditorNodeViews.tsx --trace`, six presses of
`id:edit`): a textblock's spans were one `dynamic`, so every edit in the block made all its inline leaves again, and
each app (JS) node view's element with them, though no tag changed. The spans are now an `each` keyed by a leaf's order
among the block's leaves and its node (text runs are still made again: they are runs of one native text), and a kept
leaf reads its offset from its row, so `getPos` and the node selection follow the move.

| Per edit (300 inline tags) | Before | After |
|---|---:|---:|
| Mount items | 2,104 (300 Create, 300 Delete, 300 Remove, 600 Insert, 602 Frame, 1 Text, 1 Overflow) | 304 (302 Frame, 1 Text, 1 Overflow) |
| Commit (debug) | 150–223 ms | 23–26 ms |
| Node views made | 300 | 0 |

The release build of `b36c783` measured 2,104 items and 1.2 ms a commit (T-12373). The 302 frames that remain are
needed: inserting a character before the tags moves every one of them along the line. The first commit keeps its
5,167 items and 1,814 nodes. `typing_before_inline_node_views_makes_none_again` counts the views a `NodeView` makes
while typing before 40 tags (none).

RichEditor edits walk only the blocks they change (2026-12-01, macOS arm64, Mac mini, debug CLI and host built from
`a6bfa86fb` (#3826) and from the change, headless `nsh test examples/bench/RichEditor.tsx --trace` with its paragraph
count set to 250, 1,000 and 4,000, eight presses of `id:edit`, the last four): every document change walked the whole
block tree again, rebuilding each block's position, the position index and every textblock's entry, and the window
looked up every top-level block's frame several times. The walk now covers the top-level blocks between the unchanged
ones at the document's start and end; those after the change move by the size it added, in the position list (now a
sorted vector) and their position, text and atom entries. A change with a table, or the first document, still walks
everything. The window looks each frame up once and finds the selection's block by binary search.

| Per edit (debug) | 250 before | 250 after | 1,000 before | 1,000 after | 4,000 before | 4,000 after |
|---|---:|---:|---:|---:|---:|---:|
| Timers and tasks | 387–545 µs | 120–140 µs | 1,779–2,344 µs | 226–329 µs | 3,995–5,641 µs | 499–694 µs |
| List JS (commit) | 30–41 µs | 29–35 µs | 307–433 µs | 91–124 µs | 660–881 µs | 191–248 µs |

Mount items stay at 3 per edit. What still grows with the document is cheap per block: finding the unchanged ends
(pointer comparisons), moving the blocks after the edit (two hash updates each) and the window's one frame lookup per
top-level block. `an_edit_walks_the_blocks_it_changed` counts the blocks an edit walks (at most 3 for typing, splitting
and deleting in 250, 1,000 and 4,000 blocks) and checks the tree against a full walk after each edit.

A long RichEditor document with tables (2026-11-21, Linux x86_64, Intel Core Ultra 7 270K Plus, debug, against
`ca7b8fba3`): every block reports its frame in a layout event of its own, and each event went through all of the
component's handlers to find the block's (a list of every node's), then ran the tables' controls again, one region
laying out every table and making all their handles: the first commit grew with the square of the blocks. The
component's handlers are now kept by node (`Handlers`), and each table's controls are a region that runs again when
that table, a cell of it or a box around it moves (`docs/dev/rich-editor.md`). `examples/bench/RichEditorLongDocument.tsx`
with `LINES` set, `echo 'await app.wait(100)' | nsh test … --trace`, the first commit:

| Source lines | Mount items | Nodes | Before: commit (list js) | After: commit (list js) |
|---:|---:|---:|---:|---:|
| 200 | 2,921 | 1,039 | 109 ms (46 ms) | 71 ms (9 ms) |
| 400 | 5,783 | 2,065 | 272 ms (154 ms) | 137 ms (19 ms) |
| 800 | 11,507 | 4,117 | 951 ms (714 ms) | 278 ms (38 ms) |
| 1,600 | 22,478 | 8,050 | 3,260 ms (2,792 ms) | 537 ms (74 ms) |
| 5,000 | 70,178 | 25,150 | 28,518 ms (27,019 ms), test failed | 1,724 ms (240 ms) |

The rows were measured with the same app mounted without a `Window` (the bench file wraps it in one: 70,177 items at
5,000 lines). Item and node counts are unchanged. The same document without tables went from 75 ms to 37 ms of list js at
1,600 lines (the handlers alone). `examples/bench/RichEditor.tsx` keeps its counts (13,054 items and 4,011 nodes first,
3 or 4 items an edit); its first commit went from 312 to 246 ms (list js 109 → 50 ms), and its edits, five interleaved
runs of the last four, from 409–703 µs (list js 96–134 µs) to 386–610 µs (79–95 µs). The counter keeps 56 / 10 ops,
50 / 7 mount items and 15 / 18 nodes. `an_event_looks_only_at_its_nodes_handlers` keeps an event's handler lookups the
same at 50, 200 and 800 rows.

Rust components' events read by atom (`nsh-js` `components.rs`, 2026-11-20, macOS arm64, release, against the
change below): a Rust component's event reached its `on<Event>` prop through two `String`s of its name, a `format!`
of the handler's name, a `CString` per property read and a `Vec` of one argument; its creation checked each event's
handler the same way, and slot and children readers made a `String` and a `CString` per read. Handler atoms are now
made once per event name (`Components::handlers`), names are compared borrowed (`dom::with_str`), and the other reads
take atoms without a `CString`. `bench_components`, JS time of three rounds of each version run in turn (a press: the
mean of 2,000; a first frame: the least of 40); ops and mount items are the same:

| Entry | Before | After |
|---|---:|---:|
| `PressRust.tsx`, a press delivered to `onPress` | 552–575 ns | 433–449 ns |
| `GridRust.tsx` first frame | 588–604 µs | 573–583 µs |

`PressTs.tsx` (990–1,039 ns a press) is the control. GridRust's update of 200 titles, a path this change does not
touch, read 114–116 µs before and 117–118 µs after; the other entries stay within the runs' spread.

Render keys holding a NUL: the table of what a render function rendered was written and cleared through a
`CString`, which made every such key `""`, so two of them replaced each other's content. The table is now keyed
by the whole key (`keys_holding_a_nul_render_and_go_as_others`).

Rust components' props read by atom (`nsh-js` `components.rs`, 2026-11-19, macOS arm64, release, against
`2ede573ac`): a Rust component's props effect read each of its keys (its value and renderer props and the about 20
host props it does not declare) by name on every run, making the key list again (`ComponentSpec::host_props`, one
`format!` per host prop and event) and a `CString` and an atom per key. The keys and their atoms are now made once per
spec (`Components::prop_keys`) and read with `JS_GetProperty`. `cargo test --release -p nsh-engine --test engine
bench_components -- --ignored --nocapture`, JS time, the least of three rounds of each version run in turn; ops and
mount items are the same before and after:

| Entry | Before | After | Ops | Mount items |
|---|---:|---:|---:|---:|
| `GridRust.tsx` first frame | 988 µs | 598 µs | 1,015 | 386 |
| `GridRust.tsx` update 200 titles | 485 µs | 112 µs | 200 | 63 |
| `RowsRust.tsx` first frame | 289 µs | 263 µs | 263 | 323 |
| `RowsRust.tsx` scrolling, per rebinding frame | 4.04 µs | 1.85 µs | — | — |

The TSX twins (`GridTs.tsx` 1,053 / 127 µs, `RowsTs.tsx` 320 / 2.18 µs) are the controls, unchanged. Apps that set
no props of Rust components after they mount do not show it: headless `nsh test --trace` (debug, three alternating
rounds) of `examples/bench/data-table` (open, press row `#1`), `examples/bench/Inputs.tsx` (open the Select, type a
search) and the counter keep every commit's ops, mount items and nodes, and their commit times stay within the runs'
spread (data-table's first commit 16.6–17.9 ms before, 16.9–19.0 ms after; the Select's 30.0–34.8 ms, 26.4–32.4 ms).

Many children of one parent mounted at once (2026-11-18, Linux x86_64, Intel Core Ultra 7 270K Plus, release, one
CPU, against `6442c86be`): an `each` placed its new rows by searching the parent's children for each one, and a view
made last among its siblings looked through every overlay of the surface (a document's links each have a hint
overlay) for the one it goes below, so mounting a long document grew with the square of its blocks. A new row is now
known from its own parent, the rows are placed next to the one placed before them, and only a root view or a modal
is looked up among the overlays. `cargo test --release -p nsh-core --lib bench_each_mount -- --ignored --nocapture`,
ms from `mount_root` to the finished first `MountBatch` (`FakeEngine`, 320 × 480), the least of three rounds of the
two test binaries run in turn:

| Rows of an `each` | 1,000 | 10,000 | 50,000 |
|---|---:|---:|---:|
| In a view | 10.2 → 9.4 | 195.6 → 145.3 | 3,636.7 → 955.4 |
| In a scroll view (the rows out of sight culled) | 7.3 → 6.7 | 143.3 → 140.2 | 3,683.7 → 845.3 |
| In a scroll view, a hint overlay in each row | 16.8 → 13.1 | 437.1 → 214.6 | 12,531.1 → 1,361.5 |

A scrolled frame of the same rows (20 points a frame) is unchanged: it lays the whole column out again when rows
come into sight. A long Markdown document in a `TextView` in a scroll view (`cargo test --release -p nsh-base --test
base bench_large_document -- --ignored --nocapture`, ms to mount a document read before; with content culling off,
as test drivers have it, every block's view is made):

| Document | Blocks | Culling on | Culling off |
|---|---:|---:|---:|
| 190 KB | 3,474 | 167.9 → 125.8 | 144.4 → 103.8 |
| 950 KB | 17,211 | 907.3 → 647.0 | 1,247.4 → 586.0 |
| 1.9 MB | 34,326 | 2,707.6 → 1,296.7 | 4,473.4 → 1,210.6 |

`rows_mounted_at_once_are_placed_without_a_search_for_each` keeps the siblings and overlays looked at in step with
the rows (four times the rows: about four times the work, sixteen before).

Many components whose root is not a plain view mounted at once (2026-11-18, Linux x86_64, Intel Core Ultra 7 270K
Plus, release, against `0713ce96d`): a tooltip's hint overlay or a text as a component's root takes its kind when
the component renders, and each such root went through all the mount items of the batch, so a document with a
tooltip in every code block grew with the square of its blocks. It now grows with them within a round of renders (a
batch that makes such roots over several rounds, as rows scroll into sight, still goes over its items once a round).
`cargo test --release -p
nsh-core --lib bench_component_roots_mount -- --ignored --nocapture`, ms from `mount_root` to the first
`MountBatch` (`FakeEngine`), the least of three rounds; the mount items are the same before and after:

| Rows of an `each`, a tooltip in each | 1,000 | 10,000 | 20,000 |
|---|---:|---:|---:|
| In a view | 20.4 → 6.7 | 1,745.8 → 198.5 | 6,786.7 → 339.5 |
| In a scroll view (the rows out of sight culled) | 8.9 → 8.6 | 156.2 → 142.5 | 427.9 → 323.8 |

`component_roots_mounted_at_once_take_their_kind_without_a_pass_for_each` keeps the mount items looked at in step
with the rows: for 400 and 1,600 rows in a view, 4,814 and 19,214 items looked at (1,606,400 and 25,625,600
before, sixteen times).

Words fading into a long paragraph (`text_view` with a Markdown plugin, 2026-11-18, Linux x86_64, Ryzen 9 7950X,
release, one CPU): a streamed paragraph whose newest words are spans, hidden until their turn and then fading in
by their text color, about 30 frames a second, two words arriving a frame; a word done fading joins the plain text
again. The text engine is `ApproxTextEngine` drawing colors from the text, as the desktop engines do; it counts
the characters it typesets. `cargo test --release -p nsh-base --test base bench_word_fade -- --ignored
--nocapture`, µs a frame, medians of three rounds of fading off and on in turn (the paragraph grows by 240 words
over a round):

| Words at first | Arrival: reading + commit, off / on | Frame (colors only), on | Extra a frame | Characters typeset a frame |
|---:|---:|---:|---:|---:|
| 200 | 85.8 + 3.5 / 101.1 + 21.3 | 13.7 | +46.5 | 6,053 both |
| 800 | 222.6 + 6.2 / 235.6 + 24.0 | 14.5 | +45.1 | 16,403 both |
| 1,600 | 397.8 + 9.7 / 413.6 + 27.8 | 15.6 | +49.3 | 30,203 both |
| 3,200 | 753.1 + 16.0 / 769.4 + 35.5 | 18.1 | +53.7 | 57,803 both |

Fading costs the engine about 50 µs a frame whatever the paragraph's length: the frames of colors and hidden runs
typeset nothing and mount the text once with the layout drawn, and arriving words typeset the paragraph once
either way (`fading_words_typeset_the_paragraph_only_for_new_words` keeps both). What grows with the paragraph is
each arrival, fading or not: reading the Markdown again and one typesetting of the whole paragraph. Where a
platform's cost of a fading frame grows with the paragraph, it is its drawing, not the engine.

An edit of Markdown with link or footnote definitions (`text_view/markdown/incremental.rs`, 2026-12-01, Linux
x86_64, Intel Core Ultra 7 270K Plus, release): a 40 KB document of sections that use `[docs]` and `[^a]`, with both
definitions at its end, and four characters replaced near its start, middle and end. Before, any replacement in a
text with definitions read the whole source again; now the reader keeps the source span of every top-level block,
reads only the blocks around the change together with the document's definitions, and reuses the rest. It still
reads the whole text when the change touches a definition, a heading's text or the order of footnote references.
`cargo test --release -p nsh-base --lib bench_edit -- --ignored --nocapture`, mean ms of 30 runs:

| Change | Whole source (before) | Around the change (after) |
|---|---:|---:|
| near the start | 7.29 | 0.13 |
| in the middle | 7.17 | 0.17 |
| near the end | 7.27 | 0.22 |

The same 40 KB case in `examples/bench/MarkdownDefinitions.tsx` measured 6.7–8.5 ms a commit on macOS (nightly
b36c783); the parse was most of it. `edits_of_texts_with_definitions` and `edits_parse_around_the_change` keep the
blocks read in step with the change and the result equal to a whole read.

Out-of-line rare attributes (`core/element/builder.rs`, 2026-11-18, macOS arm64, release `bench_components`
and `size_of` on the same machine, `main` against the change): `Attrs` keeps its common
fields inline and boxes eighteen rare ones (`src`, `drawing`, `element_ref`, `animated`, `bound`, `inset_*`,
`projected_*`, `render`, `window`, the accessibility set) behind `Option<Box<RareAttrs>>`, allocated on first
non-default write; `Expanded` boxes its `List`-only `ListConfig` the same way. `Attrs::PartialEq`,
`Attrs::changes`, `slots::split` / `merged` and attribute application take a `rare.is_none()` fast path, and
`None` equals an all-default box, so cleared rare fields do not keep a node unequal.

| Record | Before | After |
|---|---:|---:|
| `Attrs` | 360 B | 104 B (-71%) |
| `Expanded` | 624 B | 312 B (-50%) |
| `BoundNode` | 464 B | 208 B (-55%) |

`size_tests::rare_attrs_keep_element_records_compact_and_default_equal` pins the ceilings. In the 45,304-node
case of `#1345` the smaller `Expanded` saves ~16 MiB of resident heap. `component_bench` (`cargo test --release
-p nsh-engine --test engine bench_components -- --ignored --nocapture`, min / median, the same ops and mount
items both ways):

| Phase | Before | After | Ops | Mount items |
|---|---:|---:|---:|---:|
| `GridRust.tsx` first frame core | 1.166 / 1.285 ms | 1.090 / 1.118 ms (-6.5%) | 1016 | 387 |
| `GridRust.tsx` update 200 titles core | 169.7 / 177.8 µs | 152.0 / 157.0 µs (-10.5%) | 200 | 63 |
| `RowsRust.tsx` first frame core | 147.2 / 157.1 µs | 142.2 / 145.4 µs | 264 | 324 |
| `RowsRust.tsx` scrolling core | 7.885 µs/frame | 7.443 µs/frame | — | — |

The `*Ts.tsx` runs, which build their views without Rust component nodes, stayed within their run-to-run
spread (`GridTs` first frame 764.5 / 750.7 µs, `RowsTs` 120.1 / 119.0 µs).

Rows an `each` keeps (2026-11-17, Linux x86_64, Ryzen 9 7950X, release, against `e2479085c`): every update of an
`each` (the rows of Rust components, `element/flow.rs`; TSX's `<Each>` is `nsh-js`'s own) built a map of all its
rows, wrote each row's item and index, and sent the core an element per kept row, which the core copied, matched
and placed again. A row added also searched the old elements once per kept row and the parent's children once per
node, so an append grew with the square of the rows. Rows are now passed in order and kept while the key in its
place is each row's own, the core matches only what follows the elements a run keeps in place, and kept rows and
nodes in order are found where the last one was (`components.md`, "What comes and goes is a region").

`cargo test --release -p nsh-core --lib bench_each_update -- --ignored --nocapture`: N rows of a view and a text,
one press an update, from `Core::component_event` to the finished `MountBatch` (`FakeEngine`, 320 × 480). µs an
update, the rows' pass + the commit, means of 200 updates; medians of three rounds of the two test binaries run
in turn on one CPU:

| Rows | Update | Before | After | Mount items |
|---:|---|---:|---:|---:|
| 640 | The last row's item changes | 102.7 + 42.2 = 144.9 | 9.0 + 7.7 = 16.7 | 1 |
| 640 | A row is added at the end | 113.9 + 841.9 = 955.8 | 13.6 + 429.9 = 443.6 | 9 |
| 1,280 | The last row's item changes | 200.7 + 83.1 = 283.9 | 19.0 + 15.0 = 33.9 | 1 |
| 1,280 | A row is added at the end | 230.3 + 2172.2 = 2402.5 | 23.1 + 815.0 = 837.9 | 9 |
| 5,000 | The last row's item changes | 820.4 + 338.0 = 1158.4 | 73.9 + 66.3 = 140.2 | 1 |
| 5,000 | A row is added at the end | 1200.6 + 22137.8 = 23338.3 | 137.9 + 3614.4 = 3752.3 | 9 |
| 1,280 | Control: a text beside the rows changes | 0.2 + 4.6 = 4.9 | 0.2 + 4.6 = 4.9 | 1 |
| 1,280 | Control: a view after the rows changes its height | 0.4 + 723.9 = 724.3 | 0.4 + 729.7 = 730.1 | 2 |

A row that stays costs 222 → 26 ns an update (1,280 rows, one item changed). With keys that allocate, as
`TextView`'s `(usize, String)`, the same updates take 331.8 → 42.2 µs and 2405.8 → 858.0 µs at 1,280 rows. What
is left of a row added is not the `each`: the second control lays the rows' parent out again with no row set, and
costs 0.57 µs a row (724 µs of the 838), which this change leaves as it is.

The mount items are the same: a list changed at random (rows changed, added, removed, moved, a key twice; four
row shapes, 7,680 commits) writes the same items in both versions (`NSH_EACH_ITEMS` with the two `random_lists_`
tests of `each_updates`), and so does every step of the traces below.

A streamed reply in a `TextView`, whose blocks are rows of an `each`
(`cargo test --release -p nsh-base --test base bench_text_view_streaming -- --ignored --nocapture`; total over the
stream / average of the last 10 updates, ms, medians of three rounds of the two test binaries run in turn on one
CPU; the item counts of all 4,822 updates are equal):

| Reply | Before | After | Mount items |
|---|---|---|---|
| Typical, 20 KB | 391.4 / 0.855 | 294.3 / 0.586 | 16,421 |
| Typical, 40 KB | 1557.6 / 2.058 | 1025.7 / 1.245 | 32,809 |
| Ends in a 400-row table | 5171.9 / 16.646 | 5087.2 / 16.513 | 18,698 |
| Ends in a 400-item tight list | 2131.3 / 6.533 | 2099.1 / 6.358 | 9,742 |
| Ends in a 400-line code block | 354.6 / 0.771 | 359.0 / 0.782 | 3,666 |

The last three replies are one block made again on each update, the same work in both versions: they stay within
the 2% two builds of the same work differ by. Of what a typical update still costs per block, the layout of the
view's column is the likely larger part: by the second control above it is about 0.7 ms of the 1.25 ms at 1,280
blocks (an estimate from that control, not measured inside the `TextView`).

Headless `nsh test <entry> --trace`, three runs of each version in turn on one CPU, every mount item of every
step equal. `Bench.tsx` and the counter are plain debug builds; the two entries with a long `each` are built with
`nsh-core` and `nsh-base` at `opt-level=3` (`--config 'profile.dev.package.nsh-core.opt-level=3'`, the same for
`nsh-base`), as the plain build takes longer to mount them than a step waits. Median of the runs' mean commit:

| Entry | Commits | Before (µs/commit) | After (µs/commit) | Ops | Mount items | Nodes |
|---|---|---:|---:|---:|---:|---:|
| `examples/bench/TextViewStream.tsx`, 40 presses of 24 bytes after 600 blocks | 40 | 4,503 | 3,394 | 1 | 1 to 12 | 5,409 to 5,550 |
| `examples/bench/RichEditor.tsx`, 8 edits of the first of 1,000 paragraphs | 8 | 3,858 | 3,412 | 0 | 4 or 5 | 5,013 |
| `examples/gallery/Bench.tsx`, `app.scroll("id:photos", 3000)` | 66 | 693 | 696 | 0 to 162 | 1 to 132 | 306 to 684 |
| Counter, press `+1` | 1 | 261 | 269 | 10 | 7 | 24 |

The first commits keep their counts (19 ops / 4,220 items / 5,406 nodes, 20 / 13,058 / 5,013, 756 / 622 / 252 and
57 / 51 / 21). The last two rows are controls of unchanged work.

Per-block RichEditor updates (2026-11-17, macOS arm64, against `126d7701`): block offsets moved out
of the reactive block items into `Tree`, the blocks' `selectedNode`/`focusedNode` state and each
textblock's selection boxes are per-block signals updated only for the blocks a selection or an edit
touches, and the geometry's ordered textblock index turns `text_at` / `range_rects` into binary
searches. Headless `nsh test examples/bench/… --trace`, debug profile:

| Phase | Before | After | Ops | Mount items | Nodes |
|---|---:|---:|---:|---:|---:|
| `RichEditorMount.tsx` initial population | 353,344 µs | 34,293 µs | 10 | 2,648 → 2,644 | 1,010 → 1,009 |
| `RichEditor.tsx` initial commit (1,000 paragraphs) | 8,346,483 µs, test failed | 216,569 µs | 20 | 13,058 → 13,054 | 5,013 → 5,012 |
| `RichEditor.tsx` single-character edit ×8 | — (never reached) | 995–1,563 µs, 3–4 items | 0 | 3–4 | 5,012 |

The 1,000-paragraph run is `for (let i = 0; i < 8; i++) await app.press("id:edit")` on standard input;
the before version's initial commit alone exceeds the step timeout, so its edits never ran. Every
edit's batch carries one Text op and its selection frames.

Leaner data-table views (`base/data_table`, 2026-11-18, macOS arm64, debug `nsh test --trace` on
`examples/bench/data-table/App.tsx`, 100,000 rows × 20 columns with the first column fixed, `main` against
the change): `fixedEdge` separators and the `headerContent` wrapper of a non-sortable column mount only when
the app styles their part, the sort chevrons position inside `SortIndicator` without a wrapping view, row
marks and cell marks are separate signals so a row selection does not wake every cell's flags memo, and
`Cell::Text` shares its `Arc<str>`.

| Phase | Before | After |
|---|---:|---:|
| First commit | mount items 1,962 / nodes 594 | mount items 1,854 (-108) / nodes 558 (-36) |
| Press row `#1` commit | 354 µs | 301 µs |

`examples/counter/App.tsx` is unchanged (57 / 10 ops, 51 / 7 mount items, 21 / 24 nodes). macOS window
screenshots of the bench before and after are pixel-identical.

Batched region cleanup (2026-11-15, macOS arm64, Apple M6 Pro, against `9efc3a2c`): three interleaved before / after
pairs, a fresh headless CLI process per sample. Both builds use the workspace's development profile with
`CARGO_PROFILE_DEV_DEBUG=line-tables-only` and incremental compilation disabled. The 200-paragraph reproduction is
`nsh test examples/bench/RichEditorMount.tsx --trace`, with `await app.wait(150)` on standard input.

| Phase | Before (µs/commit, median) | After (µs/commit, median) | Ops | Mount items | Nodes |
|---|---:|---:|---:|---:|---:|
| RichEditor initial population | 3,710,044 | 292,158 | 10 | 2,644 | 1,009 |
| Counter initial frame | 273 | 281 | 57 | 51 | 21 |
| Counter press `+1` | 847 | 878 | 10 | 7 | 24 |

Every sample passes and all work counts match. The RichEditor commit includes Rust view expansion, layout and
mount-batch construction, excluding native input, mounting and drawing. The counter uses the command below and
establishes unchanged work; three pairs do not establish a timing regression or speedup for its sub-millisecond commits.
Initial region population skips listener/binding cleanup, and regions that release nodes share one sweep per
affected view before the next event round. The core regression counts zero initial sweeps for 50–800 bound rows;
simultaneous removals from 200 / 400 regions scan 1,200 / 2,400 entries in one sweep each.

```sh
echo 'await app.press("+1"); await app.wait(50)' | nsh test examples/counter/App.tsx --trace
```

Sibling position classes (`core/classes.rs`, 2026-11-15, Linux x86_64, Intel Core Ultra 7 270K Plus, dev/test profile, `FakeEngine`).
`positions_changed` counts the element siblings once per pass and restyles only the children whose
`first:` / `last:` / `odd:` / `even:` / `only:` bits differ from the bits they were last resolved with
(`position_used`), so appending a row restyles the previous last row and the new one instead of every
sibling. Mounting N rows with `odd:` + `last:` classes, one insert per row, then one commit:

| Rows | Before (ms) | After (ms) |
|---|---|---|
| 500 | 277.0 | 18.6 |
| 2,000 | 4109.1 | 98.5 |

Mounting was then still quadratic in the passes over the siblings, one per insert (the 2026-11-23 entry above).
Results match a full per-child restyle after every tree edit
(`positional_regressions`). `examples/bench/PositionalClasses.tsx` (`COUNT`, `CLASSES`, `EACH`) reproduces
the workload headless with `nsh test --trace`; these Core timings exclude QuickJS and native mounting and drawing.

Cross-platform keyboard integration (2026-11-12, macOS arm64, debug, upstream `9fd11f836` against the core at
`c46f72f8c`): one fresh process per version running the same counter command below on the same machine.

| Phase | Before (µs/commit) | After (µs/commit) | Ops | Mount items | Nodes |
|---|---:|---:|---:|---:|---:|
| Initial frame | 681 | 744 | 57 | 51 | 21 |
| Press `+1` | 765 | 918 | 10 | 7 | 24 |

Both runs passed. Ordinary views emitted the same work; these single-run smoke timings are not a speed benchmark.
Native GTK, AppKit, Android and browser checks separately exercised actual key delivery and capture.

Focused-view keyboard input (Linux x86_64, debug, against `a44d5628b`): one fresh process per version running
`printf 'await app.press("+1");\n' | target/debug/nsh test examples/counter/App.tsx --trace`.
The counter has no raw key listeners; its work counts stay unchanged.

| Phase | Before (µs/commit) | After (µs/commit) | Ops | Mount items | Nodes |
|---|---:|---:|---:|---:|---:|
| Initial frame | 524 | 507 | 57 | 51 | 21 |
| Press `+1` | 392 | 568 | 10 | 7 | 24 |

These are single-run smoke timings, not a speed benchmark. Native XTest checks separately cover capture before
defaults, menu ordering, popup-held releases and NumLock. In the native smoke app, a 1,250 ms key callback left
the GTK 100 ms timer running (12 ticks); capture never waits for that callback.

Retained RichEditor rows (2026-11-08 audit, Linux x86_64, against `058a745a`; dev/test profile with
`nsh-core` and `nsh-base` at `opt-level=3`, `ApproxTextEngine`). Editing the visible first paragraph with content
culling enabled, 80 ASCII characters per paragraph, both Core order checks applied together:

| Paragraphs | Before (ms/edit) | After (ms/edit) |
|---|---|---|
| 1,000 | 7.56 | 6.16 |
| 5,000 | 88.18 | 52.39 |
| 10,000 | 315.43 | 128.07 |

Four warmup edits precede alternating single-character insertions and deletions. These are medians of process
means: seven alternating rounds of 32 measured edits for 1,000 paragraphs, three rounds of four for the larger
sizes. Every measured edit emits one Text and zero Create, Delete or Frame items. Timing covers session dispatch,
controller synchronization, reactive updates and Core commit/settling; setup, QuickJS and native text shaping,
mounting and drawing are excluded. The two checks were measured as one variant. RichEditor's own block walk and
other document-wide work remain, so these measurements describe the saved matching and placement work rather than
linear complete-editor updates.

Follow-up `nsh test examples/bench/RichEditor.tsx --trace` against `41100f2b` (2026-11-09, Linux x86_64,
Ryzen 9 7950X, pinned to CPU 0, the same package optimization settings): three alternating runs, four warmup edits
then four measured edits per run. The median of each run's mean commit time is **15.00 → 9.91 ms** for 1,000
paragraphs. Every edit's complete mount batch matches between versions; measured commits keep 0 ops / 4 items /
4,011 nodes (one Text and three selection Frames, zero Create, Delete, Insert or Remove). Initial counts stay at
19 ops / 9,048 items / 4,011 nodes. This JS-driven headless control keeps content culling disabled and measures the
commit log, excluding the controller work outside the commit and native input, shaping, mounting and drawing.
It is separate from the Rust audit above.

The counter control (`echo 'await app.press("+1")' | nsh test examples/counter/App.tsx --trace`, one run per
version) keeps 56 ops / 50 items / 21 nodes initially and 10 ops / 7 items / 24 nodes after the press. Commit times
are 335 / 219 → 290 / 213 µs, a smoke check of unchanged work rather than a benchmark.

Markdown TeX preprocessing (`text_view/markdown/latex.rs`, 2026-11-08, Linux x86_64,
release, against `3b4f2abf`): a paragraph of
``"`a` x ".repeat(k) + "\\(x^2\\)"``, math enabled, streaming off. Eleven alternating
before / after rounds on one CPU, warmed and batched; medians, input construction excluded:

| Code spans | `latex::inline`, before → after | Complete Markdown parse, before → after |
|---|---|---|
| 1,000 | 0.853 → 0.00891 ms | 1.548 → 0.795 ms |
| 5,000 | 24.366 → 0.0450 ms | 27.794 → 4.444 ms |
| 10,000 | 96.966 → 0.0914 ms | 100.688 → 8.911 ms |

The ordered code spans are consumed with a cursor instead of searched from the start at
each byte. With streaming repair enabled, the complete 10,000-span parse took
544.17 → 453.83 ms; the repair's own scans made up the rest, until they got the same
cursor (Markdown streaming repair, below). A 35,200-byte control of 200 short
paragraphs takes 74.45 → 79.69 µs in TeX rewriting (about 5 µs more), while its complete
parse stays around 5.2 ms. Short Markdown and code spans without TeX delimiters have
unchanged complete-parse timings. These parser measurements exclude layout and drawing.

Headless `nsh test <entry> --trace` (debug, against `bba76ef7`, three fresh processes per
version, the same paragraphs in a mounted `TextView`): first-commit medians for 1,000 /
10,000 spans are 51.121 / 2731.507 → 43.521 / 1905.226 ms. Both versions send 7 ops /
16 mount items, with 3,007 / 30,007 nodes respectively. The counter control keeps
56 ops / 50 items / 21 nodes initially and 10 ops / 7 items / 24 nodes after `+1`;
commit medians 497 / 379 → 500 / 310 µs, noisy samples establishing stable work counts.

Markdown streaming repair (`text_view/markdown/streaming.rs`, 2026-11-15, Linux x86_64,
release, against `32f16354`): the paragraph ``"`a` x ".repeat(k)`` and a 600-row table with
three code spans per row (26,950 bytes), timed in `repair_streaming` alone and in a complete
parse with `streaming: true` (math enabled, the default). Eleven alternating before / after
rounds on one CPU, warmed and batched (at least 100 ms a sample); medians, input construction
excluded:

| Input | `repair_streaming`, before → after | Complete parse, streaming on, before → after |
|---|---|---|
| 1,000 spans | 3.893 → 0.0276 ms | 4.738 → 0.833 ms |
| 5,000 spans | 96.628 → 0.138 ms | 100.681 → 4.154 ms |
| 10,000 spans | 385.147 → 0.275 ms | 393.600 → 8.908 ms |
| 600-row table | 26.785 → 0.0947 ms | 37.992 → 10.835 ms |

The repair's TeX, link and closing scans carry a cursor into the ordered code spans instead
of searching all of them at each byte, so the repair grows with the text, not with the
square of its spans, and the complete 10,000-span parse is back at its time with streaming
off (8.911 ms in the entry above). Streaming the table's first 400 rows in 24-byte updates
(748 parses) takes 4.94 → 1.78 s in all, 6.60 → 2.38 ms an update. A 20,000-byte reply of
short blocks is unchanged (0.018 ms of repair, 5.65 ms parsed). The repaired text equals the
old scans' on 400,000 random inputs.

`TextView` streaming (`text_view/markdown/incremental.rs`, 2026-11-16, Linux x86_64, release,
against `e365872a`): replies arriving in 24-byte updates with `streaming: true` (math enabled),
one run per version. A `TextView` keeps what it read and reads a text that grew from its last
boundary on (`text-view.md` "Reading only what can change"); before, every update parsed the
whole text, copied its blocks and compared them all. Total over the stream / average of the
last 10 updates, in ms.

Reading the Markdown and the view's two memos of the document, value made and compared
(`cargo test --release -p nsh-base bench_streaming -- --ignored --nocapture`, which runs both
ways):

| Reply | Updates | Parse, before → after | Parse and memos, before → after |
|---|---|---|---|
| Typical (short blocks), 20 KB | 834 | 2481.8 / 5.886 → 29.0 / 0.036 | 2523.3 / 5.985 → 29.3 / 0.037 |
| Typical, 40 KB | 1,667 | 10424.2 / 13.974 → 59.2 / 0.038 | 10594.5 / 14.187 → 60.2 / 0.039 |
| Ends in a 400-row table | 748 | 1812.3 / 5.699 → 1799.4 / 5.684 | 1837.4 / 5.765 → 1802.4 / 5.694 |
| Ends in a 400-item tight list | 680 | 858.4 / 2.504 → 854.9 / 2.502 | 878.5 / 2.565 → 858.0 / 2.513 |
| Ends in a 400-line code block | 893 | 320.5 / 0.712 → 318.0 / 0.711 | 320.7 / 0.712 → 318.1 / 0.711 |

A whole update of a mounted `TextView`, from the press that adds the text to the batch of mount
items (`Core::component_event` and `Core::commit`, `ApproxTextEngine`, 390 × 844;
`cargo test --release -p nsh-base --test base bench_text_view_streaming -- --ignored --nocapture`,
run in a checkout of each version):

| Reply | Before | After | Mount items |
|---|---|---|---|
| Typical, 20 KB | 3004.0 / 7.682 | 378.2 / 0.822 | 16,421 |
| Typical, 40 KB | 13302.2 / 18.916 | 1461.3 / 1.872 | 32,809 |
| Ends in a 400-row table | 4816.2 / 15.482 | 4616.4 / 14.677 | 18,698 |
| Ends in a 400-item tight list | 2035.7 / 5.751 | 1950.9 / 5.710 | 9,742 |
| Ends in a 400-line code block | 348.1 / 0.754 | 351.7 / 0.763 | 3,666 |

Each update sends the same number of mount items in both versions (the counts of all 4,822
updates compared, `NSH_BENCH_ITEMS`). Reading no longer grows with the reply: 0.04 ms an update
at 20 KB and at 40 KB. What is left of a typical update does, about 1.2 µs a block (0.8 ms at
640 blocks, 1.9 ms at 1,280): the pass over the blocks in the two memos and, mostly, `Each`'s
pass over its rows and the commit in `nsh-core`, which this change leaves as they are. A reply
that ends in one large block parses and shows that block again on each update, as before: only
the blocks before it are kept.

Headless `nsh test <entry> --trace` (debug, one run per version): a `TextView` in a TSX entry
shows 24 bytes more of a 1,752-byte reply with each of 40 presses. Both versions make 47
commits with the same ops, mount items and nodes in each (56 down to 1 items, 372 nodes at
most), and every mount item of every step is the same; the presses' commits average
1796 → 1101 µs.

Streaming GFM table rows in OpenBitFun FlowChat (M4 Max, 60 Hz macOS window, 1440 × 900).
The same release build of the 0.7.2 host ran the shared UI with a mock backend before and after the
row cache. The transcript starts with two columns, then receives 110 rows at 45 ms intervals with
stream smoothing enabled. Ranges are the final four one-second FPS samples during delivery.

| Initial rows | FPS before | FPS after | Mean core time per commit before | After |
|---|---:|---:|---:|---:|
| 400 | 45–57 | 59–60 | 7.67–9.02 ms | 1.55–2.28 ms |
| 800 | 22–26 | 59 | 21.56–22.00 ms | 2.61–2.76 ms |

A separate `nsh test --target macos --release --trace --fps` run of the 800-row case recorded a
median commit time of 22.93 ms before the change and 2.49 ms after it. The median mount batch
contained 38 items before and 3 after, over 132 and 304 commits respectively during delivery.

Streaming tables and lists with `streamingCaret` (2026-12-13, macOS arm64, release, LTO off,
against `a0cb025ec`; `bench_text_view_streaming_phases`, 24-byte updates, 390 × 844): the caret
used to opt both renderers out of their incremental row/item caches, so every token rendered the
whole table or list again. The stable table's first row is wider than anything its tail adds, so
column resizing does not hide the row cache's cost. Totals over the stream / p50 / p95 commit
times are milliseconds; layouts are misses with cache hits in parentheses.

| Reply | Before | After | Mount items before → after | Layouts before → after |
|---|---|---|---|---|
| Stable 400-row table, no caret | 81.1 / 0.19 / 0.28 | 81.9 / 0.19 / 0.29 | 16,771 → 16,771 | 20,372 (148,378) → 20,372 (148,378) |
| Stable 400-row table, caret | 1,754.0 / 3.21 / 9.83 | 92.0 / 0.21 / 0.32 | 15,652 → 16,890 | 24,211 (3,357,999) → 27,879 (285,032) |
| 400-item list, no caret | 100.1 / 0.15 / 0.25 | 98.6 / 0.15 / 0.26 | 10,156 → 10,156 | 6,752 (242,573) → 6,752 (242,573) |
| 400-item list, caret | 873.3 / 1.25 / 2.69 | 107.1 / 0.16 / 0.27 | 11,349 → 11,349 | 10,387 (414,732) → 10,387 (414,732) |

Reconciliation already reused many of the nodes the whole-block render made again, so mount items
do not measure the wasted renders by themselves (the table's caret case also relaid out fewer wide
columns before). The regression tests count renders of content in settled rows/items directly; the
benchmark's commit and component times show the end-to-end cost. With a caret the table is now
close to its no-caret control rather than 17–35× slower at p50/p95, and the list within
about 9% rather than 8–10× slower; both no-caret controls are unchanged.

`TextView` definitions (2026-11-16, Linux x86_64, release, against `717b961b`): a text with a
link or footnote definition read from its start (the first set, a replaced text, a definition
in the block being written) built its tree, found the definition and parsed the whole text
again. That tree is now converted as it is; a definition first seen in the tree of a tail drops
what was kept and parses the whole text once (`text-view.md` "Reading only what can change").

`cargo test --release -p nsh-base --lib bench_streaming_set -- --ignored --nocapture`: about
40 KB of Markdown (78 KB in the quote's row), `streaming: true`, mean ms of 30 runs, the two
readers in alternating order, a new `Incremental` for each run; making the state before the
update, comparing and dropping the document are not timed. `Parser::markdown` is the full
parse measured beside the reader after the change.

| Update | `Parser::markdown` | `Incremental`, before → after |
|---|---|---|
| First set, no definition | 12.921 | 13.199 → 13.141 |
| First set, a link definition | 12.978 | 26.211 → 13.169 |
| First set, a footnote definition | 12.950 | 26.010 → 13.136 |
| First set, both | 12.970 | 26.097 → 13.152 |
| Replaced text, both | 12.941 | 26.052 → 13.129 |
| A final link definition grows | 12.961 | 25.935 → 13.115 |
| A final footnote definition grows | 12.917 | 25.916 → 13.110 |
| A link definition arrives after a kept text | 13.016 | 13.234 → 13.191 |
| A definition arrives in a 38 KB quote (the tail) | 25.174 | 33.728 → 33.223 |
| `` `[docs]: /guide` `` in a code span arrives, then grows | 12.985 | 0.021 → 0.021 |

Without `streaming` the rows read the same way. The second parse is gone; a first set
costs about 1.5% more than `Parser::markdown` (the boundary's bookkeeping and the shared
blocks), with and without definitions. The quote's row still read more than the whole text
there: the update in which a definition first shows in a tail read the tail, then the whole
text (the tail is the quote, half of the text). A tail with a line that looks like a
definition is now not read first (`may_define`, `text-view.md`); the same benchmark, against
`bde1a6af`, `Parser::markdown` beside the reader after the change:

| A definition arrives in a 38 KB quote (the tail) | `Parser::markdown` | `Incremental`, before → after |
|---|---|---|
| `streaming: true` | 25.314 | 33.223 → 25.860 |
| `streaming: false` | 26.456 | 33.413 → 26.951 |

About 2% over `Parser::markdown` is left, the first set's bookkeeping. What looks like a
definition is a guess, kept narrow: taking every `]:` in the tail for one was measured and
dropped, because the sequence is common in code and a reply whose Python has `if seen[key]:`
then parses the whole text on most updates. `bench_streaming` has such a reply (24-byte
updates, total over the stream / average of the last 10, ms):

| Reply | Updates | `Parser::markdown` | `Incremental`, any `]:` taken | `Incremental`, the guess |
|---|---|---|---|---|
| `]:` in its code, 20 KB | 834 | 1913.2 / 4.844 | 1686.5 / 4.425 | 28.5 / 0.034 |
| `]:` in its code, 40 KB | 1,667 | 8581.6 / 11.322 | 7640.7 / 10.765 | 58.5 / 0.035 |

The guess misses definitions it has no rule for (after indented code that looks like a fence,
after a table's last row): such a tail is read, then the whole text, as before. On 40,000
documents of random Markdown fragments it saw 3,577 of the 3,775 that define and took 1,039
of the 36,193 that do not; replies are far tamer than those.

The other replies of `bench_streaming` are as above (typical 20 / 40 KB: 28.5 / 0.036 and
58.4 / 0.037).

Headless `nsh test examples/bench/MarkdownDefinitions.tsx --trace` (debug, two runs per
version, the steps in `examples/bench/README.md`): 40 KB of Markdown with a link and a footnote
definition, set, then replaced six times by a text that differs near its start. Both versions
make the same commits (19 ops, 9,277 mount items, 16,657 nodes, then 1 op and 1 item for each
replacement) and every mount item of every step is the same. The first commit takes
522 → 427 ms, a replacement's 204.5 → 106.9 ms (parsing, expansion and layout; no native
mounting or drawing).

`TextView` long text (`text_view/markdown/incremental.rs`, 2026-11-18, Linux x86_64, Intel Core
Ultra 7 270K Plus, release, one CPU with `taskset`, least of three runs, other work on the
machine): one parse of a whole text grows faster than the text, so a long text given at once is
read in parts the way a streamed one is (`text-view.md` "Reading only what can change").
`cargo test --release -p nsh-base --lib bench_long_texts -- --ignored --nocapture` reads each text
both ways, without a plugin and with one that reads paragraphs, headings, code, formulas and tables
(the test's `Where`), and checks that the documents are equal. Sections are a heading, a paragraph
with a link and bold words, and a two-item list; the typical reply is the streaming benchmarks'
text repeated. ms, one parse / in parts:

| Text | Size | Without a plugin | With a plugin |
|---|---|---|---|
| Sections | 190 KB | 59.3 / 37.1 | 57.9 / 37.9 |
| Sections | 475 KB | 234.2 / 91.1 | 237.6 / 94.5 |
| Sections | 950 KB | 727.3 / 184.3 | 733.8 / 189.9 |
| Sections | 1.9 MB | 2444.6 / 369.3 | 2435.8 / 376.7 |
| Typical reply | 950 KB | 3902.6 / 454.9 | 3938.1 / 408.4 |
| Typical reply | 1.9 MB | 21113.9 / 734.1 | 21153.4 / 805.1 |
| One table, 20,000 rows | 928 KB | 18485.0 / 17214.1 | 17335.0 / 17283.7 |
| One list, 20,000 items | 848 KB | 452.8 / 460.5 | 490.6 / 471.9 |
| One code block, 20,000 lines | 1.1 MB | 101.3 / 101.5 | 99.4 / 101.2 |

A plugin costs about nothing next to the parse; until plugins were read in parts, a text read
with one took the one-parse column. A text up to twice the part's size, and one read whole
(definitions, plugins that turn a construct on or off, containers, MDX), is parsed once as before.
A text the boundary cannot cross costs what one parse does: the list and code block are within noise.
Before strict pipe tables were read in row fragments (above), the table was too: its own parse grew with the
square of its rows, inside `markdown-rs`.

Terminal `TextView` tables (2026-11-08, Linux x86_64, debug hosts,
`nsh test <entry> --target tui --trace`, against `71aeb06a`, seven alternating runs per version, medians):
100 body rows × 10 columns, each cell 100 `x` characters, in a 200 × 60 Cell terminal. Narrowing the table's
container from 200 to 120 Cells commits in 616.6 → 267.1 ms; its initial commit takes 964.8 → 647.5 ms.
Both versions send 33 / 2 ops and 12,995 / 5,267 mount items initially / on narrowing, with 5,376 nodes.
A 10 × 6 table (40 characters per cell, narrowed to 100 Cells) takes 45.6 → 44.5 ms initially and
25.9 → 22.7 ms on narrowing, keeping 869 / 379 items and 386 nodes. Commit times include component expansion,
text measurement and layout; terminal drawing and input latency are outside the samples.

The table shares one `computed` of its column widths (`text_view/view.rs`), borrowed by its cells and rules
through `Memo::with`: the same fitting algorithm runs once per width change, down from 1,013 times for
the 100 × 10 table. Its reactive graph and fitting kernel alone (`rustc -C opt-level=3`, same machine,
seven alternating runs, width from zero to 120 Cells) take 8.636 → 0.0535 ms, excluding construction,
text measurement, layout and drawing. All 49 paired terminal cell dumps match through consecutive widths,
repeated widths, column floors and `colspan`; hiding and remounting the tables passes on both hosts.

Live resize of a real app (Noop, 10 065 nodes, a horizontal corner drag of 6 s, release, `--target macos` package, no
sampler): window sizes per second 12 → 62-65, gap between sizes p50 86 → 16 ms and p95 about 25 ms, the window's lag
behind the pointer p50 20 → 3-4 pt. An empty page and TextEdit both do about 87 sizes per second on this machine. Text
far from the screen waits for the end of the drag, so that commit does the measuring the drag skipped, on the engine
thread. What remains scales with the page: Taffy and emitting frames over every node, and AppKit's walks over the view
tree.

The same on Linux (GTK 4 under Xvfb in a container, a page of 120 Markdown messages, `xdotool` setting about 115 sizes per
second): sizes the app handled per second 41 → 60.

Windows cursor refresh after a style batch, against main `a5036af4`, debug host, one native run per revision:
`echo 'await app.press("+1")' | nsh test examples/counter/App.tsx --target windows --trace`.
Both runs produce 56 ops / 50 mount items / 21 nodes initially and 10 ops / 7 mount items / 24 nodes after the press.
Initial commits measured 1164 → 1139 µs; press commits 380 → 329 µs. These single samples establish unchanged work
counts on the counter's unchanged-cursor path. A batch compares cursor values while applying view styles, then
refreshes once if any changed; other batches skip the cursor hit test.

GPUI idle wakeups (Linux x86_64, debug `nsh-gpui-host --bundle`, lavapipe, a headless Wayland compositor answering
frame callbacks at 60 Hz; voluntary context switches per second, all threads, over 10 s; against main `da3f1683`):
static text 4.1 → 4.2 (the `blocking` pool's two threads; no frame drawn); an `autoFocus` field while it blinks
64 → 63; the same field 14–24 s after it was focused 68 → 2.1 (the caret stays shown after GTK's 10 s); the field's
window suspended while it keeps the keyboard 13.7 → 2.1 (the blink timer stopped); unfocused 2.1 → 2.1; after a 1 s
fade ended 2.1 → 2.1. Each blink drew a frame, about 30 wakeups under lavapipe (the four `llvmpipe` threads and the
renderer's). Under X11 (Xvfb) GPUI's refresh timer keeps the main thread at ~64 a second whatever the app does
(`docs/dev/gpui.md` "Idle windows").


Span test-id metadata (macOS arm64, debug CLI, three runs per revision against `e02b40f8`):
`echo 'await app.press("Rename ID")' | nsh test crates/nsh-testing/tests/testing/queries/Spans.tsx --trace`.
The first commit stays at 31 ops / 25 mount items / 13 nodes; renaming stays at 1 op / 1 item / 13 nodes.
Rename commit times were 47–208 → 37–79 µs (medians 48 → 64 µs). The regression engine counts
zero additional preparations, measurements and layouts after a metadata update, versus an additional layout
before the fix; the mounted layout is reused, including fitted font sizes, without `onTextLayout`.
The counter control stays at 56 ops / 49 items / 21 nodes initially and 10 ops / 7 items / 24 nodes after `+1`,
matching the item-count baseline below. Its minimum initial / press times were 357 / 181 → 315 / 189 µs.
These noisy single-frame timings establish stable work counts rather than a speedup.


The first `onMouseMove` (moves with a button down too, desktops and web; since merged with the hover moves into one
`onMouseMove`): Linux x86_64, debug CLI, five interleaved runs of
`echo 'await app.press("+1")' | nsh test examples/counter/App.tsx --trace`, against main `fd772aef`.
The first commit stays at 56 ops / 49 mount items / 21 nodes; the press stays at 10 ops / 7 items / 24 nodes.
Minimum first-commit times were 277 → 280 µs, press times 180 → 189 µs (medians 189 → 202 µs for the press).
Cold-start timings varied widely (277–633 µs), so these runs establish unchanged work counts rather than a speedup.
Without mouse listeners, each backend skips the new mouse hit test. Mouse moves share the existing 8 ms hover
coalescing interval, with the latest coordinates kept independently per view and event kind (one kind since the merge).


`Editor` and `DiffView` at 200 000 lines (15 MB of Rust, Linux x86_64, release CLI, headless, `--trace`; the apps
are `mount`ed TSX building the text in JS). Editor: first frame 98 ms, of which 69 ms is the app's JS building the
string and the first commit 29 ms (22 ops / 1218 mount items / 508 nodes; before: 184 ms, fold candidates and every
row's width computed up front); a typed character, Enter or undo 1.4–2.4 ms (17 items, 77 for Enter / undo; before:
3.4 ms more, the `onChange` text built twice); scrolling 3000 points commits 13 times, 0.7 ms each (median; at most
3.3 ms, when the row window moves: before, 151 commits of 0.15 ms, one per frame, the window moving by a row). Highlighting runs off the
engine thread (before: 4 ms per frame on it, 22 s of frames to reach the end); a jump to line 199 000 shows guessed
colors in under 300 ms (12 ms of parsing per 100 lines). DiffView (a change every 500 lines): first frame 166 ms, of
which 95 ms is JS and the commit with the line diff 72 ms (3083 items); scrolling 3000 points commits 8 times, 1.9 ms
each, 16 ms in all (before: 150 commits, 51 ms). A round of the gallery's language server on 50 000 lines (macOS desktop
size, release CLI, headless): the commit taking 50 006 diagnostics and 50 002 decorations 23 ms, 7.5 and 6 ms of it
resolving them (before: 145 ms, 53 and 52 ms, four rope lookups per position; the gutter's severities and the
diagnostics at a point scanned every mark).

DiffView hunk updates (2026-12-11, macOS arm64, debug, against `39f2c560d`). In
`nsh test examples/gallery/App.tsx --trace`, set the viewport to 1000 × 720, open DiffView in Split, wait for syntax
colors, then press `label:Revert change 1`. The press commits 242 → 213 mount items (40 → 11 text items), with
30 → 0 more text items while highlighting settles. Both copies of `export default Counter;` keep their position,
and their two text updates in each of the old batches are gone. The press commit took 20.8 ms in the baseline run
and 10.0–12.1 ms in three runs with retained highlighting.

Editor highlighting at 200 000 lines (2026-11-08, Linux x86_64, release; `bench_highlight_200k`, ignored, in
`crates/nsh-base/src/editor/bench.rs`: the repository's Rust and TSX repeated, the controller's passes played as they
run): the first screen's colors 25 → 2.4 ms in Rust and 259 → 13 ms in TSX (the language's regexes cold: Oniguruma's
compile about 20 times faster than fancy-regex's, and the job stops at the last line in view), the parse 21 000 →
62 000 lines/s in Rust and 4 900 → 20 000 in TSX (a jump to the end shows a guess in 0.8 / 4.8 ms, was 5 / 19 ms; the
parse from the top reaches it in 3.2 / 9.9 s off the engine thread, was 9.5 / 41 s; 52 MB of tokens and states), a
typed character's colors 0.6–1.4 ms off the engine thread (0.3 ms on it), typing far past the parse guessed again
(before: the colors it continued until the parse came). The gallery's Editor demo, debug, headless: its first colors
505 → 35 ms after it asks for them (the first job now runs while the turn that mounts it goes on).

The gallery's Editor demo at 200 000 lines (its TypeScript sample pasted 3449 times, a macOS window of 1440×900,
release CLI, `--target macos --trace`): the paste's commit 21 → 13.5 ms; a sample pasted into that file 8.4 → 5.7 ms
(1832 items: the gutter measured its digit once per row, an element made again per row for each number); the commit
taking the 6900 problems 12.4 → 7.4 ms (fields read by atom, not through a C string allocated each). The engine's idle
collection walks the whole VM, 30–90 ms with the demo's language server holding the file's model: it ran every second
between the turns of pastes and of the server's slices (21 collections in the run), now only after 0.3 s without a
message or a due timer (7, none between pastes).

`pointer-events-none` regions (2026-11-08, a mounted TSX `Editor` of 200 000 lines, release CLI, headless,
`--trace`): the commit that shows the first syntax colors 11.5 → 1.2 ms (75 mount items). Each view inserted under the
rows' `pointer-events-none` walked the whole region, twice (1600 spans into 2500 views); the core notes the regions a
round changes and works each out once before its mount items (`classes.rs` `flush_pointer_events`). The first frame
sends 2631 mount items instead of 2885 (no `ViewProps` set and set back in one commit); a typed character commits in
0.37 ms, 14 items (was 0.40 ms, 15).

- counter, headless (debug): first frame ~0.5–0.65ms (58 ops / 49 mount items), one tap ~0.15ms (12 ops / 8 items).
- counter, Catalyst (release): first frame ~1.05–1.15ms (of which ~0.7ms is cold CoreText layout of 10 texts), one tap ~0.12ms.
- Hot reload: ~120ms from saving a file to the device running the new version (file event latency and ~60ms of development
  bundling included); applying a hot update takes 0.2–0.5ms on the engine thread.
- gallery Photos list (`examples/gallery/Bench.tsx`, debug, headless): first frame 653 ops / 224 nodes, ~2.7ms (list bind
  rounds included).
- Paced list binds (`Bench.tsx` scrolled 3000 pt, release, headless, three runs): the first commit binds the viewport,
  786 ops / 641 mount items in ~1.1ms (1226 / 1029 in ~1.5ms when the whole overscan bound with it); the overscan
  follows in commits of ~165 ops / 138 items. 43 commits and 1923 items in all (40 and 1943 before), commit median
  ~0.26–0.31ms either way.
- Photos scrolling (release): a frame that rebinds one row is 4 ops / 4 mount items; frames that reveal no new row call no JS and produce
  no batch. `list_bench` runs at ~9µs per frame back to back (JS ~4µs; ~30µs / JS ~20µs before reactivity went native) and
  ~50µs with caches flushed between frames, but ~60–150µs after the thread sleeps 10ms. The difference is the CPU clocking down while the thread sleeps (Apple CLPC), not the code path; neither QoS (the engine
  thread is USER_INTERACTIVE) nor the Mach time-constraint policy changes it. Judge optimizations by the back-to-back and flushed-cache numbers:
  single-frame `nsh test --trace` timings are dominated by the clock state.
- Lists in their parent's viewport (`viewport="parent"`; gallery Lists › Page, release, headless,
  `app.scroll("id:page", 3000)`): 49 commits, 651 ops / 647 mount items, median commit ~90–100µs; once the window is
  full, a frame that rebinds one row is 6 ops / 8 items (the page's scroll view moves the list; no `ScrollBy` while
  the rows match their estimates). Lists of their own pay nothing for it: `Bench.tsx --scroll 3000` and the
  gallery's Lists pages send the same mount items in every commit before and after (1226 ops / 1029 items first,
  1064 ops / 914 items over 39 scrolling commits), with commit times within the run-to-run spread.
- On Catalyst (release), rebinding one row while scrolling slowly takes ~0.4ms (clocked down) and rebinding a whole screen of ~32 rows on a
  fast fling 0.9–1.6ms.
- Host startup (`Host::new`, release): ~75–155µs (clock state). The web APIs add nothing until first used, then ~90µs to
  make their classes (`bench_first_web_global`; as JS they cost ~0.8ms as source, ~0.33ms as bytecode). The standard
  modules add `Buffer` (~30µs warm, ~70µs in a process's first VM; made at startup: it must exist before hardening
  freezes `%TypedArray%.prototype`) and the async runtime over the plain one (~12µs). The first `new WebSocket`
  starts the VM's tokio I/O runtime (~12µs and a worker thread); `process` and `crypto` are made on first use
  (`standard::LAZY`), and `WebSocket` is one of the lazy web classes (`web/websocket.rs`, ~4µs of their making; as
  a JS facade it cost ~190µs on first use). Installing `Buffer` keeps NSH's lazy web globals unmade. On a Linux x86 desktop (shared, noisy) `Host::new` is ~105µs warm and ~460µs
  cold in a trace's first VM, close to main's; the counter's hardened release first frame (`nsh trace
  examples/counter`, minimum of 81 interleaved runs) is ~650µs against main's ~540µs, of which `Buffer`'s cold
  setup is ~70µs.
- Android passive press feedback (arm64 emulator, debug; one `nsh test examples/counter/App.tsx --target android --trace`
  run before and after): the first commit stays at 56 ops / 49 mount items / 21 nodes, and the tap at
  10 ops / 7 mount items / 24 nodes. First-commit core times were 56.8 → 112.7 ms, tap core times
  3.85 → 4.09 ms; first-frame totals were 127.3 → 124.5 ms. These noisy single runs establish unchanged
  engine work counts, not a speedup or a measurement of Java touch dispatch. Passive feedback reuses the root's
  touch tracker; observers are picked at finger-down and cancelled when a native gesture takes over.
- Android, animated values (Pixel 10 Pro, 120 Hz, release-dev host, the gallery's Animations demo with its three loops,
  `simpleperf stat` over 10 s, three runs each): the UI thread runs ~4.09 G instructions before setting the camera
  distance only when it moves and ~2.99 G after (-27%), its CPU time ~2.22 → ~2.04 s; `Mounter.outputs` gets 1000+
  values a frame there (ART allocates the array as a large object), every bound value of the page, moved or not.
  RenderThread is unchanged (~18.2 G).
- Android, a keyframe animation's `animationFrameRate` (Pixel 10 Pro, Android 17, packaged release gallery, arm64; the
  display at 60 Hz; Tailwind's hero `animate-ping` with `animationFrameRate: 30` added locally, against none; 6 s of
  `top` for the app and SurfaceFlinger, two rounds each, alternated): 320–324 → 166–168 frames, the app 26.0–27.5 →
  17.8–18.3%, SurfaceFlinger 20.8–21.3 → 18.0–18.5% (`Mounter.keyframes`, `Effects.animationFrameRate`).
- Android, endless keyframes out of sight (Pixel 10 Pro, Android 17, 120 Hz, packaged release gallery, arm64; the
  gallery's Tailwind page scrolled two screens down, its `animate-ping` above and its `animate-spin` / `-ping` /
  `-pulse` / `-bounce` below out of sight; 6 s of `top` each, two rounds each, alternated): ~50 fps → no frames, the
  process 31.6–31.8 → 0–0.1%, SurfaceFlinger 21–22 → 0.1–1.1% (`Mounter.heldKeyframes`). At its top (the ping in
  sight) ~45 fps both; scrolled to them, they play on.
- Android, animated images out of sight (Pixel 10 Pro, Android 17, 120 Hz, packaged release gallery, arm64; the
  gallery's Image page at its top, its GIF and animated WebP below the fold; a fresh process per round, 6 s of `top -H`,
  two rounds each, alternated): 63–64 fps → no frames, the process 48–51 → 0%, RenderThread 31–32.5 → 0%
  (`Mounter.heldImages`). Scrolled to them, they play on.
- Android, canvases out of sight (Pixel 10 Pro, Android 17, 120 Hz, packaged release gallery, arm64; Stocks → LUMO's
  detail with its live ticks, a fresh process per round, three rounds of 10 s, `top -H` per thread and `gfxinfo`
  frames; medians): a canvas whose animated values change out of sight no longer redraws (`Mounter.heldCanvases`).
  At the top of the page (the trade tape's and depth chart's canvases below the fold) the UI thread ~25.1 → ~19.0%,
  the process ~118 → ~112%, 121 fps both; scrolled to the bottom (the intraday chart's pulsing ring out of sight) the
  UI thread ~24.2 → ~17.5%, RenderThread ~48.8 → ~46.3%, the process ~117 → ~107%, ~121 → ~111 fps. What still
  draws there every frame is in sight: the trade flow's springing bars and the price flashes.
- Android, a frame's damage and corner pieces (Pixel 10 Pro, Android 17, 120 Hz, packaged release gallery, arm64;
  fresh processes; `Box.recheck`, `Box.childDrawsIn` per piece, `docs/dev/pitfalls.md`). Progress idle (only its
  indeterminate bar moves; 10 s of `top -H`, builds alternated, four rounds each): damage the scroll view → the bar
  (~310 × 16 px, `atrace` "Drawing"), RenderThread 55–60 → 34–35%, hwuiTask0/1 5–7 → ~1%, the process 80–90 →
  54–58%, the UI thread 8–10 → 12–14% (the new checks ~1.1% of it, timed; the rest is the UI thread landing on the
  little cores more often, 42 → 59% of its running time). Styles, dragged up and down over its Liquid Glass and
  progressive-blur cards (ten drags in ~11 s, three rounds): 21 → 558 frames, p50 3400 → 29 ms, p99 3450 → 48–81 ms;
  the RenderThread's `prepareTree` 1669 → 0.96 ms a frame, its `Drawing` 24 → 13 ms. Stocks and the rest of a
  13-page `gallery_sweep` are unchanged within run-to-run noise.
- Android, square one-color borders as rectangles (Pixel 10 Pro, Android 17, 120 Hz, packaged release builds, arm64;
  fresh processes, builds alternated, three rounds each; `Decor.drawBorders`, `docs/dev/pitfalls.md`). A box whose sides
  differ (a row's `borderBottomWidth`, a table cell's right and bottom borders) filled its border as an outer-minus-inner
  ring path, which Skia triangulates (`TriangulatingPathOp`) and whose antialiasing fills its path atlas; square solid
  sides of one color are now filled as rectangles. `listbench` (10,000 rows, each with a bottom border; atrace `gfx`
  ops per frame while dragging): `TriangulatingPathOp` 22.9 → 0, `Atlas full` 1.45 → 0, `FillRectOp` 6.9 → 4.0; six
  back-and-forth drags (`/proc` CPU): RenderThread 3.26–3.34 → 3.09–3.18 s, the process 6.01–6.10 → 5.68–5.96 s; ten
  flings: RenderThread 4.94–5.20 → 4.85–4.99 s. The gallery's DataTable dragged up and down: `TriangulatingPathOp`
  94.4 → 2.0 a frame, RenderThread 3.52–3.91 → 3.38–3.71 s; frames and p99 within run-to-run noise.
- Android, a canvas's paths kept between replays (Pixel 10 Pro, Android 17, 120 Hz, packaged release gallery,
  arm64; fresh processes; `CanvasPainter.stable`, `docs/dev/pitfalls.md`). The Stocks watchlist idle (each row's
  sparkline replays on every frame for its pulsing ring; 10 s of `top -H`, builds alternated): texture uploads 29 →
  ~4 a frame (`atrace` "Texture upload", the curves' masks, now only after a quote changes; the rings are ovals),
  hwuiTask0/1 4.7–5.3 → 1.0–1.3% each, RenderThread 36–40 → 26–34%, the process 81–90 → 62–78%. On the UI thread
  a replay takes ~13 µs more (timed: 89–92 → 103–107 µs, ~0.9% of a core at the watchlist's ~700 replays a second).
- Android, a canvas's prefix recorded once (Pixel 10 Pro, Android 17, 120 Hz, packaged release gallery, arm64; fresh
  processes; `CanvasBox.drawSplit`). The Stocks watchlist idle (each sparkline's ring pulses; its curve, fill and
  `destination-out` fade come before the first animated value; 10 s of `top -H`, three rounds each, alternated with
  the build before it): render passes ~12 → ~2 a frame (`atrace` `OpsTask`: the sparklines' layers are kept), frame
  p50 8 → 6 ms, RenderThread 31.6–32.5 → 26.3–28.4%, the UI thread 15.6–17.2 → 14.1–15.9%, the process 69.7–74.4 →
  66.2–70.2%.
- Android, boxes and texts that draw inside (Pixel 10 Pro, Android 17, packaged release gallery, arm64; fresh
  processes, 8 s of `top -H` and `atrace` damage, three rounds each, alternated; `Box.drawsInside`,
  `TextBox.measureInk`, `docs/dev/pitfalls.md`). Animations idle (its native-motion card loops; rounds at ~60 fps):
  damage the page below the toolbar (1080 × 2091 px) → the card (996 × 797), RenderThread 41.8–42.1 → 26.1–26.5%,
  hwuiTask0/1 3.9–4.1 → 0.8–1.0%, the process 57.1–58.3 → 43.9–44.0%; at 120 fps 89.9 → 69.2%. Its UI thread
  5.8–6.1 → 9.3–10.0%: it ran on the little cores in 10 → 49% of its running samples. Tailwind at its top (an
  `animate-ping`): damage the page → the 41 × 41 px dot, RenderThread 17.7–18.3 → 12.7–13.0%, the process 27.6–27.8 →
  22.5–23.7%. Stocks (a shadowed button and chip row keep the page unclipped) and DataTable (an ellipsized status
  line) still damage the window; there measuring the texts as their layouts are set costs ~16 µs each (timed:
  ~300 a second on Stocks, ~0.5% of a core), within the run-to-run spread. A 140-shot `shot_sweep` of the gallery
  differs only in live content.
- Android, shaders' frames presented on a thread of their own (Pixel 10 Pro, Android 17, 60 Hz, packaged release, arm64;
  2 and 8 `nsh.time` fills of 160 × 120 pt; per-thread CPU over 6 s with the buffers queued counted by `atrace`;
  `Renderer::present_frames`, `docs/dev/shaders.md`). Both builds queue the same ~65 frames a second per view. The UI
  thread takes 26.8–27.3 → 11.3–11.4% of a core with two and 47.9 → 11.9% with eight. The process's CPU time grows
  (50.8–51.4 → 77.2–78.1%, 88.8 → 115.5%) as its clock falls: `simpleperf stat` over 5 s, two rounds each, reads
  6.1–7.0 → 5.8–6.9 G cycles at 1.75 → 1.05–1.18 GHz with eight, and 2.6–2.9 → 2.8–3.1 G with two. Before, the window
  drew only every other frame in most runs (8 of 11 samples); after, every one (11 of 11).
- Android, batches posted while a frame is pending (vivo V2505A, Android 17, 60 Hz, packaged release, arm64; an endless
  `animate-spin` and a 16 ms JS timer that changes a text; a local probe timing each batch from `NshView.submit` to
  `Mounter.apply`, medians of 600 batches, four rounds each, alternated; `NshView.toUi`): the first 600 batches
  waited 9.7–12.1 → 0.10–0.19 ms. Later the device's buffer queue backs up (RenderThread's `dequeueBuffer` ~15 ms,
  the UI thread waiting for it in `postAndWait`, in both builds) and batches waited 19.5–20.8 → 12.4–14.2 ms.
- Android, plain texts at an opacity (vivo V2505A, Android 17, packaged release, arm64; a scroll view of 300 rows,
  each with two texts at `opacity` 0.55 and 0.4, flung up and down for 6 s under `atrace`, three rounds each,
  alternated; `TextBox.hasOverlappingRendering`): HWUI's `alpha caused saveLayer` 62–63k → 0 (~97 a frame), render
  passes (`OpsTask` executes) 1264–1277 → 688–705, RenderThread `DrawFrames` 2.60–2.67 → 2.00–2.17 ms a frame and its
  `renderFrameImpl` 1.06–1.08 → 0.71–0.72 ms. Where two glyphs overlap (`ry` here) a few pixels draw up to 59/255
  darker, as in a TextView without spans.
- Android, decoded images uploaded before their frame (vivo V2505A, Android 17, packaged release, arm64; a scroll
  view of 80 distinct 1080 × 720 JPEGs at full width, swiped through for 8 s under `atrace` (`gfx view hwui`), three
  rounds each, alternated; `Images.uploadSoon`): RenderThread `Texture upload` of those bitmaps inside `DrawFrames`
  29 of 29 (10.1–11.9 ms in all) → 4–11 (1.9–5.4 ms); the rest run before the frame that shows them, while the UI
  thread gets to it. Frame times stay within the run-to-run spread on this GPU (~0.35 ms an upload); an upload costs
  more on slower GPUs and for larger bitmaps.
- Android, decorations drawn without a background node (arm64 emulator, Android 16, packaged release; one page opened
  and closed every 60 ms, every other opening with the change, medians of each opening against its neighbors, 49–82
  a side; `FrameMetrics` of the first frame; `Decor.decorate`). `View.draw` records a background into a render node of
  its own. Boxes, texts and images draw their decoration themselves: recording the frame takes 39% less on 200 empty
  views (1.30 → 0.80 ms), 21% on 40 rows of texts, 17% on a `List`; syncing it to the RenderThread 46%, 36% and 35%
  less. On 60 shadowed cards the recording stays within the spread (±7% between equal builds).
- Android, contained images (arm64 emulator, Android 16, 1080 px wide, dev runtime, December 2026): six 2000 × 1333 JPEGs
  with `objectFit: "contain"` in full-width views hold 17.8 MB of textures decoded at their view's exact size, 61.0 MB at
  their power-of-two sample's (which halves only from twice the size needed). Process PSS 123 MB against 168 MB. The
  scaling takes 3 to 12 ms (one 23 ms) after a decode of 10 to 48 ms, on the decode threads. A page of the same shape
  on a Pixel 10 Pro (Android 17, 1080 px wide, packaged release, three starts each): PSS 256 → 148 MB.
- Android, going back (Pixel 10 Pro, 120 Hz, dev host, Text → the gallery's index with the back button, `gfxinfo
  framestats` over the 300 ms slide, three runs each): 23 → 33 frames, mean frame time ~35 → ~13 ms, RenderThread
  issue ~12 → ~5.5 ms a frame once the slides move by whole pixels; after a back gesture's release ~13–19 → ~4–5 ms.
  The first frame still records the index again (it was `INVISIBLE`): 20–44 ms of UI-thread drawing.
- Android, views made on an empty theme (arm64 emulator, Android 16, packaged release; one page opened and closed every
  60 ms, every other opening with the change, medians of each opening against its neighbors, 60–82 a side;
  `Mounter.unthemed`). The constructors of `View` and `ViewGroup` look all their attributes up in the context's theme
  (`obtainStyledAttributes`, 12% of the UI thread while pages open). Boxes, texts and images are made with a context
  whose theme is empty until they are made: `Mounter.apply` takes 26% less on 200 empty views (4.1 → 3.0 ms), 20% on 40 rows of texts, 14% on 60 cards
  and 11% on a `List` (±7% between equal builds).
- Android, opening and closing a page (Pixel 10 Pro, Android 17, packaged release compiled ahead of time; `main` from
  before the two entries above (d60e72dbb) and after them (25b26163c), which holds other changes too; five rounds
  taking turns, 6.5 s of each page a round, CPU time from `schedstat`). UI thread for one opening and closing: 200
  empty views 13.6 → 10.1 ms (−26%), 60 shadowed cards 18.9 → 16.1 ms (−15%), 40 rows of texts 18.8 → 16.7 ms (−11%);
  no run overlaps, and a second copy of the old build stays within 3%. RenderThread: −16% on the empty views, the
  others within the spread. The `List` page is too noisy to tell (11% between the two old copies).
- Android, push and back (Pixel 10 Pro, Android 17, 120 Hz, packaged release, the gallery's Text, Image, Scroll,
  List, Stocks and Canvas from the index and back with the back key, five rounds each, `gfxinfo framestats`): the
  screen a pop reveals keeping its display list (`StackBox.dispatchDraw`, `Decor.setVisible`) and the slides moving
  hardware layers take the slowest back frame's UI thread from 22–36 ms to 2–5 ms and missed frames from 23–32 to
  7–14 per page (p90 frame 35–58 → 14–32 ms). What remains is the RenderThread drawing both screens into their layers
  in the slide's first frames (14–29 ms). Pushes are unchanged (no push frame over 25 ms on the UI thread).
- Android, clipping to continuous corners (Pixel 10 Pro, Android 17, 120 Hz, packaged release; the gallery's index,
  whose banner of ~330 canvas dots and cards clip to continuous corners): a scrolled frame uploaded ~440 textures,
  one clip mask per draw inside those boxes, and took 7–8 ms of RenderThread; drawing their children clipped to
  rectangles and corner layers (`Box.drawInCorners`), ~20 uploads and 4–5 ms. Going back to the index (the same six
  pages, five rounds each, two runs before and three after, interleaved): missed frames per back 1.3–2.2 → 0.4–2.1 and
  the slowest RenderThread frame of a back 27–41 → 14–26 ms (Stocks 70 → 49 ms: its own page, live charts drawn into
  the slide's layer, is what remains). GPU memory after scrolling the whole index: 146–149 MB before, 116–118 MB after,
  of a 125 MB budget; layers of the whole box were ~1 missed frame per back faster but kept 167–169 MB.
- Android, glass surfaces (x86_64 emulator, Android 15, SwiftShader, 1080 × 2400 at 2.625x, packaged release; an app
  of four pages of about the screen's size in a horizontal pager, each with a 24 pt backdrop blur, a 28 pt outer
  shadow and a 1 px inset rim, under a blurred header and tab bar; eight swipes, `gfxinfo` p50 over three
  interleaved runs): 105 → 17 ms a frame (RenderThread ~61 → ~16 ms); shadows alone 32 → 10 ms, blur alone 34 →
  12 ms, neither 6 ms. A blurred drawer sliding over them: 150 → 31 ms. Box shadows come from cached bitmaps
  (`Decor.drawCachedShadow`), backdrops are recorded at the size their blur needs (`Backdrop`).
- Android, backdrops over a covered screen (Pixel 10 Pro, Android 17, packaged release, the gallery's Styles opened
  from its index, three interleaved runs each, `gfxinfo` and `atrace`): its progressive blur's five backdrop layers each
  recorded the index too (676 views) while the push showed it, though Styles' opaque screen covers it there, and the
  RenderThread walked it again for each (`prepareTree` 112–146 ms in each of the push's first frames). Starting each
  backdrop at the nearest group whose opaque background covers it (`Backdrop.coveredFrom`): `prepareTree` 4–7 ms, the
  slowest frame of the open 300–357 → 88–116 ms, p90 150–250 → 53–69 ms. What remains is drawing the five blurs during
  the push (`Drawing` ~12 ms a frame). The blurred card's pixels are unchanged.
- Android, backdrops over animations (vivo V2454A, Android 17, packaged release; rows under two-layer edge blurs at the
  top and bottom, two round glass buttons and a blurred dock, a canvas of 504 dots drawn again at 30 fps, `gfxinfo
  framestats` medians over three interleaved runs of 10 s each): backdrops referring to the window's render nodes were
  replayed and blurred again whenever the canvas drew, wherever it was. Recording into pictures, and again only after
  something behind changed (`Backdrop.changed`): canvas outside the blurs 20.8 → 16.9 ms a frame (RenderThread 13.0 →
  9.1 ms), a blur over another blur 25.3 → 18.0 ms (17.6 → 10.3 ms), rows scrolling under the blurs 17.4 → 9.6 ms (13.8
  → 7.4 ms; the UI thread 0.55 → 1.8 ms drawing the pictures again; janky frames 3.5–9 % → 0.2–1.5 %), the canvas under
  the blurs 23.2 → 20.4 ms (back on render nodes: a picture of it took ~3 ms), a WebView behind the dock 20.2 → 19.8 ms
  (render nodes, unchanged).
- Android, backdrops over many views (same phone and probe, with a scene of 30 cards of about ten views each, shadows
  and borders, over a canvas texture, under the edge blurs, the two round buttons, the dock and four views of glass;
  medians of three interleaved runs of 8 swipes): a picture of the cards takes 1–2 ms, so by `COSTLY` alone the
  backdrops went back to render nodes, and each walked the ~230 views behind it: 260 ms a frame, 115 ms of it in
  `prepareTree`. Weighing the picture against that walk (`Backdrop.costly`): 40 ms, `prepareTree` 5 ms (the UI thread 7.2
  → 9.5 ms). The canvas under the blurs (47.8 → 47.3 ms) and the plain rows (11.4 → 11.6 ms) keep their paths.
- Android, a page scrolling under blurs (Pixel 10 Pro, Android 17, 120 Hz, packaged release, two alternating runs of
  each build, `gfxinfo framestats` medians): the 30 cards with shadows of the entry above 50.4 → 14.7 ms a frame
  (RenderThread 22.4 → 10.2 ms, before drawing on the UI thread 5.9 → 3.6 ms), janky frames 40 % → 0.5 %; a fling of a
  three-column grid of image cards under one blurred bar (#8020), before drawing 1.42 → 0.80 ms, a frame 7.5 → 6.9 ms.
  Cards are drawn into the backdrop from pictures kept of them (`Backdrop.drawKept`), shadows from bitmaps.
- Android emulator (arm64, release): rebinding one gallery row while scrolling ~0.3–0.4ms (JS ~60µs); text costs per new
  text: `PrecomputedText` ~120µs, measure ~50µs, final layout reused. First gallery frame 20–50ms (noisy on the emulator).

- Gradients mixed in Oklab (`cargo test --release -p nsh-core bench_gradient_oklab -- --ignored --nocapture`, a
  Tailwind gradient of three stops): ~0.5µs for one of nearly one color (no stop added), ~4.2µs blue / purple / pink
  (11 stops), ~7.9µs red / lime / blue (33 stops, out of sRGB's gamut halfway), paid when the node's classes apply.

- Rust components vs the same component in TSX (`component_bench`, which writes its screens as `examples/bench` has them; release, minimum of the runs;
  a button written as a Rust component and the same button in TSX, `TsButton.tsx`, styled to draw exactly alike),
  with the Rust button running once (its props bound) and, in brackets, as it rendered again and was diffed before:

  | | Rust button: JS / core | TSX button: JS / core |
  |---|---|---|
  | first frame, 200 buttons (ops) | 0.42ms / 1.04ms [0.75ms] (1015) | 0.85ms / 0.64ms (2415) |
  | one update of all 200 titles (ops) | 0.15ms / 0.44ms [0.48ms] (200) | 0.13ms / 0.34ms (400) |
  | first frame, 1000-row list | 0.17ms / 0.23ms [0.19ms] | 0.23ms / 0.18ms |
  | scrolling the list, per rebinding frame | 1.5µs / 6.1µs [6.3µs] | 1.5µs / 5.3µs |

  JS does half the work or less. Running once costs the first frame ~40% more core time than rendering did: each
  bound part of an element is a computation of the graph that runs as the view is made (its first value is applied
  with the element's static parts, `core/views.rs`), and each prop a signal (`element/prop.rs`); the rest of the core's
  time (node creation, styles, Taffy) is the same in both. Updates cost what they change: an update of one title runs
  its text's and label's bindings, and a large view with one changing value costs what that value costs
  (`bench_view_tick`, below). The components' JS face must stay one effect per instance reading the props directly
  (one more only for a `tooltip`, where one is given):
  the first version (Solid's `splitProps` / `mergeProps` / `spread` in the former JS runtime) cost 4.0ms of JS for
  the same first frame, more than the TSX button.
- Rust components run once (`cargo test --release -p nsh-core bench_view_tick -- --ignored --nocapture`, a view of
  300 static rows and a counter text, one press per frame): the press and the binding it runs take ~0.3µs, the commit
  ~82µs (the text's relayout and the tree's layout pass), one mount item. The former model rendered the whole view
  again and diffed it: ~312µs per commit for the same view.
- High-frequency updates (`cargo test --release -p nsh-core bench_high_frequency -- --ignored --nocapture`: `Board`, a quote board of
  80 rows of a mark and five cells, 961 views, the first cells of 40 rows changing together on each press):
  ~4.4µs per event, then per commit ~140µs when the cells have a size of their own and ~180µs when they take their text's, 40 mount
  items either way. Nearly all of the commit is Taffy laying the dirty paths out again (~116µs of it, measured once by timing the
  commit's phases): a changed text dirties every view up to the root, and the flex algorithm of the root and of each changed row runs
  again over all their children, fixed cells included (nothing stops the dirtying at a view whose size its content cannot change); the
  frame walk is ~10µs, the texts (the tests' engine) under 2µs. This is the baseline relayout boundaries are measured against.
  With relayout boundaries (`LayoutTree::is_boundary`): ~36µs per commit for the fixed cells, each changed cell laid out on its own
  and nothing above it; content-sized cells are not boundaries (their size is their text's) and stay at ~180µs.
  With texts that measure as before (`LayoutTree::measures_as_before`: a changed text measured again for every input the layout asked
  of it; the same answers, and nothing is laid out again): ~20µs for the fixed cells and ~15µs for content-sized cells whose values
  keep their widths (the tests' text engine gives every character one width, as tabular figures do), against ~185µs before; when
  every value changes width (a sign coming and going) nothing measures as before and the commit is ~192µs, against ~184µs (the
  answers recorded and measured again). The component benchmark's update of 200 titles: core 0.19ms (Rust Button) and 0.09ms
  (TSX), against 0.43ms and 0.35ms.
- Rust components' handles (`handle_bench`: `cargo test --release -p nsh-engine --test engine bench_handles --
  --ignored --nocapture --test-threads=1`, 1000 calls in one press, the minimum of 200 presses, per call; steady
  state of five runs). In brackets, when `AnimatedValue` was an `Rc` of its node and `ElementRef` an `Rc` of its
  slot rather than `Copy` handles their owner keeps (an access is a thread-local, an index and a generation check):

  | call | per call |
  |---|---|
  | `AnimatedValue::set` | 8.3–9.2ns [8.2–9.7ns] |
  | `AnimatedValue::timing` (its end dropped) | 14.6–16.9ns [13.0–14.2ns] |
  | `AnimatedValue::interpolate` of a node made before (the handle the current owner keeps of it) | 26.5–27.5ns [20.3–20.9ns] |
  | `ElementRef::node` | 1.2ns [0.2ns] |
  | `ElementRef::focus` | 12.5–14.4ns [8.8–9.1ns] |

  Deriving a node again under an owner that keeps a handle of it returns that handle (30–31ns while it made a new
  slot each time). They are used when a view is made and on events, never per frame (the graph runs by node id), and left
  `component_bench` and `nsh trace` of the Rust gallery's Animations and Gestures pages (taps on their controls) where
  they were: the same ops and mount items in every commit (Animations: 2029 items on the page's first frame, then
  4 / 10 / 9 / 9 / 3 / 3 / 17 for Release, Stagger, Sequence, Loop, Stop, Reset and a curve; Gestures: 815, then
  4 / 14 / 3 / 10 / 4 / 2), the commits' times within their run-to-run spread.
- Rust components' structure (`origin/main` against these changes: `Copy` handles, listeners and tasks under their
  owner, every listener of an event walked in place, Delete with no Remove for what leaves a nested component,
  children passed on to a nested component, a component rooted in another made on its host, slots filled with no
  holder and passed on, what a view gives a component's element on its root; release, minimum / median):
  `component_bench` GridRust first frame JS 392–395µs / core 0.97–0.98ms before, 408–415µs / 1.01–1.02ms after,
  200 titles JS 135µs / core 412–422µs before, 145–146µs / 428µs after, RowsRust first frame core 209–211µs before,
  232µs after, scrolling 5.75µs / 6.07–6.11µs per rebinding frame core, JS 1.43µs / 1.51–1.54µs; the same ops and
  mount items (1015 / 2217, 200 / 400, 500 / 617). The renaming commit alone, the same code as before, measured right
  after gives the later numbers (GridRust core 1.01ms, RowsRust 229µs and 6.0–6.1µs), so the difference is the
  machine's drift between the runs, not the changes. `handle_bench` (two runs each): `set` 8.0–8.4ns before,
  8.8–9.6ns after; `timing` 11.9–14.8 / 15.2–15.8ns; `interpolate` of a node made before 18.8–24.6 / 29.5–29.9ns;
  `ElementRef::node` 0.2 / 1.2ns; `focus` 8.0–8.1 / 9.5–9.7ns. Release `nsh trace` (nine interleaved runs):
  `Bench.tsx --scroll 3000` the same 1205 ops / 1008 items first and 1064 ops / 914 items over 39 commits (first
  commit 1.33 / 1.65ms before, 1.35 / 1.64ms after; the scrolling 14.8 / 15.9ms against 15.4 / 16.2ms). The Rust
  gallery (its app's command line built release, five interleaved runs, the index and each demo page opened with
  `--wait 1500`): the same mount items in every commit of every page (index 1012, Stocks 1102, AI Chat 793, Lists
  900, Animations 2029, Form 1293, ...), but for the Stocks page's ticks after it opens, which follow a generator
  seeded by the clock; a page's first commit 1.0–5.0ms either way, inside the run-to-run spread (index 1.16 / 1.86ms
  before, 1.46 / 2.03ms after).
- Calls into Rust from JS (`class_bench`: `cargo test --release -p nsh-engine --test engine bench_calls -- --ignored
  --nocapture --test-threads=1`, min / median of 20 runs, per call, the JS loop included). A member or function that
  is not `async` runs in the call and converts its values directly (`docs/dev/rust-classes.md`); one awaited
  converts its arguments in the call into the closure an op carries, the core runs it, and its boxed result in the
  core's events settles the promise (thousands issued in one turn, so this is their throughput, not one call's
  latency, which also waits for the engine's turn). In brackets, when ops and replies were JSON (`Command::Native`,
  a table of held instances, a `$return` event):

  | call | per call |
  |---|---|
  | a JS method (the floor) | 34ns / 38ns |
  | `#[class]` method taking and returning a number | 36ns / 37ns [34ns] |
  | the same taking a `#[derive(JsObject)]` `{ x, y }` | 139ns / 140ns [138ns] |
  | `#[module]` function without a context | 28ns / 28ns [27ns] |
  | `#[module]` function with `cx` (an op), awaited | 560ns / 566ns [1.58µs] |
  | `async` `#[module]` function, awaited | 618ns / 627ns [1.69µs] |
  | `async` `#[class]` member, awaited | 632ns / 637ns [2.15µs] |

  A synchronous call costs what a JS method call does, ~16× less than an awaited one; reading an object's fields is
  most of the object case (one property read through QuickJS each). Typed calls made the awaited ones 2.8–3.4×
  cheaper: no JSON either way, no name lookup of the function or member, no table. Rust components' props crossing
  typed (`Prop::RustProp`) left `component_bench` where it was (GridRust first frame JS 405–415µs, core 1.01–1.03ms,
  update of 200 titles JS 133–148µs, core 395–436µs, against 410–420µs / 1.01–1.06ms / 138–150µs / 411–443µs; the same
  1015 / 200 ops and 2217 / 400 mount items), as `nsh trace` did for the gallery (`Bench.tsx --scroll 3000`: the same
  1205 ops / 1008 items first and 1064 ops / 914 items over 39 scrolling commits) and `examples/bench`.
- Canvas recording (release `nsh trace`, minimum of the runs): in the former JS runtime, 2500 iterations of
  `beginPath`, `moveTo`, `lineTo`, `lineWidth =`, `strokeStyle =`, `stroke`, `fillRect` (17 500 calls) recorded into a
  JS array in ~1.4ms, the same with methods generated from the specs as with a hand-written class (an A/B of the two
  mechanisms in one QuickJS run: 4.16 vs 4.22ms, medians within 1%, for 80 000 calls).
  Decoding that drawing in the core (`nsh_core::js::canvas::decode`, from the QuickJS array) takes ~0.52–0.57ms
  (`cargo test --release -p nsh-js --lib bench_canvas_decode -- --ignored --nocapture`), as the hand-written decoder
  it replaced did (0.57ms).
  A drawing whose marks each read an animated value of their own (`bench_canvas_decode_animated_slots`: 1 000 /
  10 000 / 40 000 arcs, a radius each, same command) decodes in ~0.12 / 1.1 / 4.7–5.1ms (Apple M6, 2026-12-09), linear
  in the values read; before slots were indexed it took 0.22 / 12 / 180ms.
  Recording the same through `Painter` (`cargo test --release -p nsh-core --lib bench_painter_animated_slots -- --ignored
  --nocapture`: 1 000 / 10 000 / 40 000 animated values, each read twice) takes ~13µs / 0.15 / 0.65ms (0.25 / 22 /
  355ms before).
  The native context records into a Rust list (`nsh-js` `canvas.rs`): the same 17 500 calls take ~1.0–1.1ms
  (~1.7ms in the former JS runtime, measured A/B), and 12 of them plus decoding one commit 21–22ms (61ms).
- Rows a component takes from JS (`Rows`, `data: T[]`), read once per data set (a stream replaces the whole array on
  each update): `cargo test --release -p nsh-js --lib bench_rows_decode -- --ignored --nocapture`, best of 10–30 reads,
  median of five alternating runs (Apple M6 Mac mini, 2026-12-10). The host reads every row in one pass and turns each
  field name into text once per data set, not once per row; before, each row listed its names as strings and read
  each field by name again.

  | Rows | `{t, open, close, volume}` before → after | with a string field before → after |
  |---|---|---|
  | 1 000 | 149 → 49µs | 203 → 66µs |
  | 10 000 | 1.51 → 0.49ms | 2.01 → 0.66ms |
  | 50 000 | — | 10.3 → 3.3ms |
  | 100 000 | 14.8 → 4.9ms | — |

- Retained SVG paths (`examples/bench/CanvasPaths.tsx`): QuickJS keeps the source of `Path2D(svg)` and parses it on
  first use, sharing the cached geometry across recordings, so a path that is never drawn is never parsed. Apple M6
  (macOS, arm64), dev profile, 2026-12-07, against `4d1f776` (main) and the earlier version of this change that parsed
  in the constructor (eager). Three alternating runs per version; 25 presses per mode, first five discarded: `event js`
  median / nearest-rank p95 of each version's 60 samples, in microseconds:

  | SVG line segments | Event | main | eager | lazy (kept) |
  |---|---|---|---|---|
  | 4 | 64 strokes of one retained path | 542 / 682 | 235 / 259 | 245 / 279 |
  | 128 | 64 strokes of one retained path | 5262.5 / 5649 | 271.5 / 374 | 268.5 / 329 |
  | 4 | 64 paths constructed and stroked once each | 684 / 892 | 624 / 754 | 637 / 708 |
  | 128 | 64 paths constructed and stroked once each | 5477 / 6610 | 5510.5 / 6792 | 5469.5 / 6974 |
  | 4 | 256 paths constructed and replaced, without drawing | 572 / 620 | 1523 / 1673 | 608.5 / 660 |
  | 128 | 256 paths constructed and replaced, without drawing | 602 / 667 | 20382 / 25078 | 650.5 / 669 |

  Reusing an unchanged SVG-only path avoids parsing and allocating its geometry on each use (about 20× at 128
  segments); constructing and drawing once costs the same; constructing without drawing stays within about 8% of main
  (one small allocation per path), where parsing in the constructor was 34× slower. The event includes the JS
  callback, recording and decoding, not native painting; every redraw submits the same 1 op / 1 mount item / 9 nodes,
  and construction alone submits none. Composite paths still copy the cached geometry into a new path per drawing.
  An earlier eager-parsing run on Linux x86_64 (2026-12-03) showed the same reuse gain and the construct-only
  regression this lazy version removes. To reproduce, run `nsh test examples/bench/CanvasPaths.tsx --trace` with 25
  presses of each of `id:reuse`, `id:fresh` and `id:construct` on standard input; discard each mode's first five
  `event js` samples. Change `SEGMENTS` to 4 for the small path. Redirect the full trace, which prints every path
  operation.
- Canvas text on macOS (`cargo test --release -p nsh-platform-macos --lib bench_canvas_text -- --ignored --nocapture`,
  a 40 × 8 quote table of 320 `fillText`s painted into a 760 × 820 point bitmap at scale 2, Apple Silicon): with each
  canvas keeping its fonts and `CTLine`s (`canvas/lines.rs`), a paint with the same texts (a window being resized)
  takes ~0.34–0.41ms and one after a new drawing changed every text ~1.5–1.6ms, against ~11.2–11.8ms either way when
  every paint made a font, an attributed string and a line per text.
- `OffscreenCanvas` on Windows: the UI thread records, submits the drawing and its copy, and maps the read-back
  bitmap once a Direct3D event query polled every timer tick says the GPU is done, so a large image costs it the
  recording and one copy of its rows, never a wait for the GPU; unpremultiplying and PNG encoding run on a thread.

- Where JS time went in the former JS runtime (release `nsh trace`, which logs `event js` per dispatched event;
  2026-10-16, before the runtime went native): with Solid in JS, the empty app's eval was ~250µs (all of it the
  runtime and Solid starting), counter's ~380µs (first frame ~500µs), and a counter tap spent a median 52µs in JS
  (handler, Solid's updates, the microtask flush and the op decode) against 17µs of core commit (11 ops, 10 items).
  The native reactive graph (`nsh-js` `reactive.rs`, still under the JS runtime), measured A/B on the same loaded
  machine: empty eval ~210µs vs ~300µs, counter eval ~330µs
  vs ~460µs, counter tap median ~47µs vs ~69µs in JS, gallery list rebind (`list_bench`) JS ~4µs vs ~21µs per frame.
- The native runtime (`native-pipeline.md`) against the former JS runtime, release, the same counter app (a counter,
  `<If>`, a 3-row `<Each>`) on both: bundle 886 B JS / 1.7 KB bytecode vs 14 KB / 19.6 KB, eval ~95µs vs ~390µs, tap
  median ~5µs vs ~14µs in JS, commit ~15µs vs ~22µs. Scrolling a 1000-row `List` (avatar, two texts, a bound color)
  6000 pt: ~77µs vs ~150µs of JS per rebinding frame, commit ~205µs vs ~276µs.

## Keyed children reordered (all platforms)

Measured on an Apple silicon Mac (jason-macmini-lb) on 2026-11-26, debug, `main` at `d04027d7c` against the change.
Reordering n keyed rows was O(n²) in the engine, in two places:

- `Core::match_children` looked up each kept row (`NewChild::Kept`) and each keyed element in the old elements with
  `Iterator::position`, comparing keys (`SharedString`). Rows still in order were found where the last one was, but
  a reversed list searched them all for each row. The old elements are now indexed by key the first time one is not
  where it was (`OldKeys`; up to 16 old elements are still searched in order).
- `LayoutTree::remove_child` ran `Vec::retain` over the parent's layout children for each child moved or removed.
  It now stops at the child and removes it.

`cargo test -p nsh-core --lib bench_each_reverse -- --ignored --nocapture` (`FakeEngine`, no content culling): n
rows of an `each` set to their reverse, then to the first row moved last, from the signal write to the finished
`MountBatch`. Milliseconds a commit, median of 5; the mount items are the same before and after:

| Rows | Row | Update | Before | After | Mount items |
|---:|---|---|---:|---:|---:|
| 1,000 | text | reverse | 16.61 | 6.50 | 2,999 |
| 4,000 | text | reverse | 201.34 | 34.16 | 11,999 |
| 8,000 | text | reverse | 772.06 | 92.25 | 23,999 |
| 1,000 | text + view | reverse | 43.54 | 10.50 | 4,998 |
| 4,000 | text + view | reverse | 610.30 | 79.42 | 19,998 |
| 8,000 | text + view | reverse | 2,425.50 | 272.95 | 39,998 |
| 8,000 | text | control: first row moved last | 37.05 | 38.68 | 16,001 |
| 8,000 | text + view | control: first row moved last | 53.18 | 55.96 | 24,002 |

The control builds the index once (its last row is not where it was), about 4% more in debug.

On macOS, with the leaf list change (#3377) applied, `NSH_LEAF_BENCH_ONLY=1` (`tests/native/mount.rs`,
`leaf_bench`: n keyed texts in one plain view, each step timed until the leaf layers show it), three runs per size,
medians, run at normal priority. Wall time in milliseconds, main thread CPU in brackets:

| Leaves | Step | Before | After |
|---:|---|---:|---:|
| 1,000 | reverse | 51.3 (37.5) | 41.3 (37.4) |
| 4,000 | reverse | 338.0 (158.2) | 171.5 (149.6) |
| 8,000 | reverse | 1,056.5 (373.3) | 375.1 (311.1) |
| 4,000 | clear | 83.1 (29.7) | 33.6 (26.9) |
| 8,000 | clear | 270.1 (75.2) | 71.5 (57.1) |
| 8,000 | mount (control) | 765.5 (621.3) | 765.6 (622.5) |
| 8,000 | prepend (control) | 96.7 (79.7) | 99.6 (80.6) |

Reverse now grows linearly. Clear is faster too: each removed leaf no longer ran `retain` over its parent's layout
children.

## End-to-end jank: startup and frame gaps (all desktops)

The micro-benchmarks above time the work of a commit. They cannot see a frame that waits without working, as in
#3365 (a new window waited out a 250 ms timeout on every launch), or a long frame in the middle of a scroll.
`examples/bench/jank/` measures those from the outside, on the platform's development host:

```sh
python3 examples/bench/jank/jank.py              # against baseline.json; exits 1 over budget
python3 examples/bench/jank/jank.py --stall 150  # the app blocks 150 ms before it mounts: must fail
python3 examples/bench/jank/jank.py --runs 5 --write  # record this platform's baseline
```

What it measures, and when it fails:

| Metric | What | Fails when |
|---|---|---|
| `startup_ms` | `open()` of a TSX app to its window on screen with the first rows (median of the runs) | baseline + 100 ms |
| `frame_p95_ms` / `frame_max_ms` | main-thread time per drawn frame, the worst second's p95 and the max | p95 > 8.3 ms |
| `gap_p50_ms` / `gap_p95_ms` / `gap_max_ms` | time between drawn frames while three loops animate, then while a 10,000-row List scrolls | p50 > one refresh + 1 ms, max > 50 ms |

The frame cost budget is 8.3 ms, one refresh at 120 Hz, whatever the display's rate. Gaps follow the display: they
are one refresh when nothing is dropped. Run it from a terminal (or `tools/interactive.sh` on an agent host): at
background priority macOS stretches the main thread's timers, and the gaps measured are the scheduler's, not NSH's.

Baseline, macOS (2026-11-26, Apple M6, `nsh 0.6.0` nightly 2026-11-24, debug development host, 800×600 window, 5
runs; the screen was locked, so the display link ran at about 45 Hz, not the display's 60):

| Scenario | Startup | Frame p95 / max | Gap p50 / p95 / max | Over one refresh |
|---|---:|---:|---:|---:|
| Launch | 576 ms (564–596) | | | |
| Animation (3 loops) | | 0.60 / 0.65 ms | 22.3 / 26.0 / 28.4 ms | 0% |
| List scroll (10,000 rows) | | 3.37 / 4.01 ms | 21.4 / 27.5 / 29.5 ms | 0% |

The gate, checked: with `--stall 150` startup is 744 ms (730–779) and the run fails with
`FAIL startup 744 ms > baseline 576 ms + 100 ms`; without it, 584 ms passes.

Baseline, Linux (2026-11-26, Intel Core Ultra 7 270K Plus, Hyprland on Wayland, 60 Hz display, `nsh 0.7.1` (f78eace),
5 runs at nice 0 on an idle machine):

| Scenario | Startup | Frame p95 / max | Gap p50 / p95 / max | Over one refresh |
|---|---:|---:|---:|---:|
| Launch | 575 ms (563–595) | | | |
| Animation (3 loops) | | 1.62 / 2.57 ms | 16.7 / 17.1 / 19.2 ms | 0% |
| List scroll (10,000 rows) | | 2.24 / 3.71 ms | 16.7 / 17.4 / 18.4 ms | 0% |

The gate, checked: with `--stall 150` startup is 732 ms and the run fails with `FAIL startup ... > baseline + 100 ms`.
Run it on an idle machine: a first Linux run taken while parallel cargo builds kept the load at 18–20 measured the
scroll's p95 frame cost at about 10 ms and failed the 8.3 ms budget, against 2.24 ms idle.

Not covered yet: the Rust app's startup (the #3365 probe, a Rust app whose window content is in the commit that
opens it, timed 783 ms median after the fix against 962 ms before it on the same host, debug), and p99: the monitor's
line gives each second's p50 / p95 / max, so the worst p95 and the max stand in for it.

## Settled TextView lists in scrolling replies

On macOS arm64, a 60 Hz release host scrolled into a completed reply with 350 formatted
list items in an 80-turn transcript. With identical upward wheel input, two runs of each
mode in the same binary gave peak frame processing of 34.3 / 36.7 ms with eager items
and 5.5 / 4.0 ms with the runs deferred (now the default for settled lists of 96 items or more). Returning to the tail was measured separately.
A 640 × 480 headless `nsh test --trace` of 350 numbered items reduced first-commit mount
items from 5,979 to 910 and nodes from 1,757 to 237. The renderer and its selection
behavior are described in [TextView](text-view.md).

## Views made over frames (all platforms)

A list row bound in the overscan, or a long reply staged into a chat, used to make its whole subtree in one batch:
hundreds of native views nobody sees yet, created and committed by the platform in one frame (423 views took one 87 ms
frame on macOS, mostly the Core Animation commit). The core now spreads them (`crates/nsh-core/src/core/pace.rs`):

- once a turn has made 64 views, a view about to be made in a scroll view or a list cell waits, culled as content culling
  holds views back (laid out, given a frame, made at once by a command for it);
- after each layout the waiting views that show (their frame meets the viewport of every scroll view and list around
  them) are made at once, down to their leaves; the rest come in later turns, nearest the viewport first, at most 32
  views or 4 ms a turn, and the engine asks for a display frame while some wait;
- content culling's overscan keeps the same budget;
- while the user scrolls, content culling and what counts as showing reach ahead the way the scroll moves, by its last
  steps within a bound, so a fast scroll finds its content made (scrolls the core sends, and jumps, reach no further).

Views not made yet are not in the platform's accessibility tree, as culled content is not: they are out of sight and
come within a few frames. Selection and select-all read the core's nodes, not native views. Test drivers turn content
culling off, which turns pacing off, so their steps reach every view. Nothing waits that may show away from its frame
(sticky, followers, overlays, screens, modals, views scaled, rotated or moved by a value of no known bound), nor
anything outside scroll views and lists.

A view translated by a value the core can bound waits like any other, its rectangle widened by how far it may move
(`Core::reach_of`). The core follows every animation op on its way to the platform (`crates/nsh-core/src/animation/reach.rs`)
and keeps the interval each value has held and may hold (its values, its animations' targets with their easings' and
springs' overshoot, a decay's bounds) and how interpolations and math nodes map them; values a gesture or a scroll
view drives, and decays without bounds, have none. Intervals only grow, and an op that widens one makes the core look at
what it culls again in that commit, before the platform runs the animation. Animated opacity and colors move nothing.
Before, a page of sections that fade and slide in (the gallery's `Appear`, every `DemoPage`) made every view of every
section in one frame.

A deleted subtree leaves its window with its root at once; on macOS the views are freed over the next frames, at most
1 ms a frame (`nsh-platform-macos` `mount.rs`, `release_later`), not in the frame that shows what replaced them.

Reproduce: `cargo test -p nsh-core --release --lib -- --ignored big_rows_bench --nocapture` (a 480 pt list of rows of
420 views each, 5 rows bound). Linux x64, release:

| | first batch | later batches | batches |
|---|---|---|---|
| before | 2,105 views (4,640 items), core 1.04 ms | none | 1 |
| after | 100 views (290 items), core 1.02 ms | 32 views each (96 items), core < 25 us | 64 |

Every view in sight is in the first batch in both. The platform's cost is per view made, so at the macOS figure of
about 0.2 ms a view the first frame goes from about 420 ms of platform work to about 20 ms, and each later one about
6 ms.

## Shader pictures on Linux

What the GTK backend reads back for shaders' pictures (`nsh-platform-linux` `shader.rs`, `docs/dev/shaders.md`), and
when. A picture is drawn, rendered by the window's GSK renderer into a texture and downloaded synchronously on the
main thread, so the work is held by counts the backend's tests check on Xvfb, not by timings of one machine:

- An effect or a running transition pictures its children only when GTK drew one of them again since the last
  picture (`same_nodes` over the render nodes GTK kept) or the core marked them (`ShaderInput`). An effect that reads
  `nsh.time` draws itself on every frame, which takes the children's kept nodes and compares them, without rendering
  or downloading: ten frames over unchanged children are one picture, a child drawn again one more
  (`an_effect_renders_its_children_again_only_after_they_change`). Before, every frame rendered and downloaded the
  box and its overflow (400 × 400 points at 2× is 2.5 MB a frame).
- A view that reads `sample_backdrop` takes what is behind it again (the surface's views drawn anew up to it,
  rendered, downloaded and hashed) at most once per painted frame: after a batch (the core marks every backdrop
  reader once anything changed, `ShaderInput`) and after a view that draws before it changed on the UI thread (an
  ancestor's own drawing, or a view drawn earlier); a change on the UI thread in it, above it or in a shader's own
  frame takes nothing. A picture whose pixels hash as the last one's is not given to the shader, which then renders
  no frame for it: a change that leaves the view's box as it was costs the drawing, the readback and the hash, not
  an upload and a shader frame. Each reader is listed once, however often its layer is sent (every uniform update
  sends it). Before, any change on the UI thread took every reader's backdrop again and gave it to its shader.
- Telling whether a change on the UI thread draws behind a reader (`behind`) climbs both to where their branches
  meet and compares the two children there, walking on from both toward the last child: as far as the nearer of the
  other one and the end, whatever their places among their siblings. A reader already marked for the next painted
  frame, or without a GPU device, is not looked at, so of a frame's changes behind it only the first is ordered.
  Before, every change counted its own and every reader's place among its siblings at every level (`draw_path`, two
  allocations): a header reading its backdrop over a list of 2,000 changing rows walked about two million siblings a
  frame (row *i* counted the *i* rows before it), and now none (`ordering_a_change_walks_past_no_rows_before_it`).
  `backdrop_ordering_cost` (ignored; `--release --ignored --nocapture`) times both orders over such a list.

## Continuous corners on Linux

Measured on 2026-11-05 using the actual `NshView` snapshot implementation:
GTK 4.24.1, Intel Arrow Lake-S GPU, Vulkan renderer, Wayland, 1200 × 800
points at 2×, 60 Hz. The debug test moves and redraws 100 identical
110 × 70 point cards (radius 20) every tick, warms up for 30 ticks and
samples 180 frame-clock intervals. No screenshots or texture downloads
occur during measurement. CPU is process CPU time / wall time, where
100% means one core; it includes warm-up.

```sh
cargo test -p nsh-platform-linux --lib continuous_corner_frame_cost -- --ignored --nocapture
```

Before path reuse (`237dfd88` plus the background benchmark), continuous
backgrounds averaged 33.33 ms / 30 updates per second; circular backgrounds
averaged 16.67 ms / 60. Reusing paths alone restored backgrounds and clipped
borders to about 60, but 100 blurred continuous shadows still averaged
39.73 ms / 25.2 updates per second. Retaining their vector render nodes alone
was insufficient (32.36 ms / 30.9).

The final implementation retains equal paths and renders unchanged continuous
shadows to GPU textures once, without readback. Shadows include all shape,
color, offset, spread, blur and inset inputs in their cache key, together with
device scale. Scaling, rotation and perspective transforms use the original
vector drawing to preserve quality. Path retention is limited to 128 entries;
shadow retention to 64 entries and 16 million pixels, with a 4 million pixel
limit per shadow. Larger shadows use vector drawing.

| Scene | Corners | Mean interval | p95 | p99 | Updates/s | CPU | Intervals >25 ms |
|---|---|---:|---:|---:|---:|---:|---:|
| Background | Circular | 16.67 ms | 18.03 ms | 18.10 ms | 60.0 | 27.0% | 0 |
| Background | Continuous | 16.67 ms | 18.30 ms | 18.46 ms | 60.0 | 31.8% | 0 |
| Clipped child + 2 pt border | Circular | 16.66 ms | 18.23 ms | 18.52 ms | 60.0 | 37.5% | 0 |
| Clipped child + 2 pt border | Continuous | 16.67 ms | 18.51 ms | 18.67 ms | 60.0 | 35.7% | 0 |
| 8 pt blurred outer shadow | Circular | 16.66 ms | 18.30 ms | 18.47 ms | 60.0 | 33.7% | 0 |
| 8 pt blurred outer shadow | Continuous | 16.67 ms | 18.41 ms | 18.66 ms | 60.0 | 33.7% | 0 |

These are update intervals, not GPU execution times or confirmed presentation
timestamps. GPU utilization, cold-cache cost, heterogeneous-card cache pressure,
animated shape/blur changes, transformed shadows and 120 Hz were not measured.
The test is explicit/ignored and does not impose timing assertions in CI.
Pixel tests compare cached inset/outset shadows with vector rendering and check
that changed radius, blur and color do not reuse stale images.

The separate five-layer backdrop-blur probe (~15 FPS including full texture
readback) is not this implementation. Linux `backdropFilter` remains unsupported.

## The browser engine (published web apps)

Headless Chromium over CDP, a published package (`nsh package --target web`), 2026-10-28:

- A call from app code into the runtime (a signal read or set, an element made) outside a Wasm entry costs ~1µs
  however many values the app holds: the weak tracing runs after the call, not inside it, at least 100ms apart
  and twenty times as long after a run as it took (`values.js` `schedule`, `collectDelay`). With a full trace per
  call it cost ~0.11ms at 1 700 retained values and ~1.2ms at 14 400 (a chat of 165 messages of 20 signals each),
  and a message pushed every second froze the page.
- Typing into a controlled `Input` beside 10 000 rows that each hold a handler, a key every 80ms, 2026-11-11: with
  accessors keyed by numbers and the accounting spaced by its own cost, the accounting took ~3.65ms per key instead
  of ~9.4ms and script ~5.4ms instead of ~10.7ms; with the CPU slowed 4×, accounting ~3.6ms instead of ~50.4ms,
  script ~6.9ms instead of ~65ms, main-thread task time ~20.9ms instead of ~79.5ms per key.
- The gallery's DataTable demo, quotes ticking every 33ms and no scroll, 10s: the rows are read a row per call
  (`JsHost::primitives`, op 49), ~220 000 value calls in 3s instead of ~8.7 million (a cell took five), script
  ~2.65s instead of ~3.86s, main thread ~4.7s instead of ~5.95s, garbage collection ~52ms instead of ~162ms.
- The same demo scrolled, the frame rate unlimited (`--disable-frame-rate-limit`): the animator sends every bound
  value with each batch (the gallery's sidebar: ~69 canvas slots, ~26 transforms, ~7 opacities), and `nsh.js` writes
  and draws only those that changed, and draws a canvas again when its size changes, not when it moves. The wheel,
  300 steps of 30pt: main thread ~3.8s instead of ~4.5s, median frame ~9.2ms instead of ~12.2ms; its scroll bar
  dragged 150 steps: script ~4.3ms per batch instead of ~5.6ms.
- Shader views (`nsh.js`, `docs/dev/shaders.md` "The web"), the gallery's Shaders page in a Chrome window over CDP
  (1200 × 713 points at 2×, 120 Hz, Apple M5 through ANGLE's Metal renderer, the development host), 2026-11-04:
  two `nsh.time` shaders in sight, then the `ScreenEffect` (Duotone) turned on below them. With the screen effect,
  each frame asked for two `shaderFrame` callbacks, so the frames doubled until one display frame took 9 to 24 s;
  now it holds 120 fps (p50 8.3 ms, p95 9.5 ms), ~3.3 ms of `shaderFrame` a frame, ~3 ms of it the surface's picture
  (`paintInputs`). Each view drawing into the corner of a shared canvas that fits the largest and copying it out,
  instead of resizing the canvas to each view and transferring it whole: ~0.1 ms a view (`drawShader`) instead of
  ~0.65 ms, and of ~1.6 ms with the screen effect, whose size the canvas took and gave back on every frame; the page
  without the screen effect ~0.3 ms of `shaderFrame` a frame instead of ~2 ms.
- Switching to a dense screen with many new text styles (fonts and line heights) in one batch, 2026-12-06: the
  reproduction app of issue #4661 (a sidebar and a list, then a schedule with ~34 new font and line height pairs),
  headless Chromium at 1280×800 with the CPU slowed 4×, a trace of the switch and of the first mount, two interleaved
  rounds of five runs (medians per round; layout counts are exact, times were taken on a loaded host). Text line
  metrics are now measured once per batch, before the batch changes the page, instead of as each run is placed.
  The switch: 261 → 171 `Layout`s, 9 → 2 of them over 50 dirty objects (a layout of much of the page),
  `UpdateLayoutTree` 101 / 111 ms → 19 / 13 ms, longest task 512 / 574 ms → 316 / 246 ms. The first mount:
  99 → 76 `Layout`s, 3 → 2 large ones, `UpdateLayoutTree` 26 / 41 ms → 19 / 19 ms, longest task 307 / 362 ms →
  213 / 243 ms; its `Layout` total rose, 21 / 34 ms → 41 / 46 ms. Switching back measures nothing new (one layout
  before and after).
- Screens stacked under the shown one at `opacity-0 pointer-events-none` (each fades in where it is, as tabs and
  pages of a desktop app often do), 2026-12-23: a desktop app's whole-window prototype of 13 screens, 22 900
  elements of which 21 600 sit on the hidden screens with 12 CSS spinners, headless Chromium 151 at 1600×1000 with
  software rendering, the median of 20 pointer moves, each to the second frame after it. The browser repainted and
  re-layerized the hidden screens for each frame a spinner drew (`Layerize` was most of a frame), so the page used
  the main thread all the time. A view at opacity 0 that takes no pointer events and has no animated opacity now
  falls asleep once its opacity transition has finished (`updateAsleep`: `.nsh-asleep`, `content-visibility: auto`
  under an empty clip): ~50 ms instead of ~110 ms (p95 ~52 ms instead of ~128 ms), the idle main thread ~0.31 s busy
  a second instead of 1.0 s, and a click that switches screens ~250 ms instead of ~280-315 ms. Taking in the content's
  styles before the batch that shows it, instead of after, made a switch ~70 ms slower: the browser styled the screen
  twice.
- What has `content-visibility: auto` matters, as Chromium checks each such element against the viewport every frame.
  Main-thread time a frame in plain pages of the same shape, headless Chromium 151, 2 s each:

  | Hidden screens | Neither | On each child and row | On the sleeping view |
  | --- | ---: | ---: | ---: |
  | 13 screens of 870 direct children | 6.1 ms | 13.1 ms | 1.3 ms |
  | The same in one wrapper each | 6.9 ms | 1.4 ms | 1.3 ms |
  | 6 screens, each a scroll view of 500 rows | 2.8 ms | 2.1 ms | 1.0 ms |

  `content-visibility: hidden` on the sleeping view took 1.0-1.4 ms in these, but nothing in it can take the focus.

## Linux startup memory budget

The startup target is 50 MB (50,000,000 bytes) **RSS**. Report PSS and USS alongside it; neither replaces the RSS
criterion. On `e4cc287dd`, GTK 4.24.1, NVIDIA 615.78.08, Wayland at 1.6×, 480×640-point windows, two launches each,
8 s after resizing: minimal TSX with the full GL runner 162 MiB RSS / 65–66 MiB USS; the TSX template 164 MiB RSS;
gallery's phone-layout index 257 MiB RSS. A js-only Cairo runner gets minimal TSX to 97 MiB RSS / 31 MiB USS.
The measured configurations do not satisfy the budget. Bare GTK with Cairo is already 82 MiB RSS on this host.
The run is a resident snapshot, not a startup peak, and keeps page/driver caches between launches.

What NSH itself adds is measured as private dirty memory over a bare GTK window, the same host, one batch
(`docs/benchmarks/linux-memory-baseline-2026-11-05.json`): with GL the GTK window holds 36.7 MiB (129 MiB RSS), the
Rust template 41.6 (150), the TSX template 45.4 (163); with Cairo 15.2, 19.1 and 24.3 (82, 101, 115). NSH adds 4–5 MiB
for Rust and about 9 MiB for TSX; the 50 MB RSS target lies below the bare GTK window's own RSS with either renderer.
GL launches vary by about 60 MiB of private dirty memory in the bare GTK window as well: the driver's, not NSH's.

Reproduction and tradeoffs: `website/docs/performance-report.md`, Linux memory investigation.
Samples: `docs/benchmarks/linux-memory-2026-11-05.json`. Tools: `examples/gallery/tools/memory.py` and its
`memory-gtk.c` control. The sampler rejects logged startup errors; failed split bundles are excluded from results.

Priorities for further implementation, with before/after measurements on the same page and renderer:

1. Native gallery chunk delivery: `nsh build --split` shrinks the entry from ~1.3 MiB bytecode to 77 KiB, but the
   Linux release runner does not provide its static/dynamic chunks. Wire trusted bundle chunks and async loading
   through `Bundle` / `MountSink::load_chunk`, then verify loading/navigation/disposal before measuring savings.
2. Source-map lifetime: `Bundle::read_trusted` loads a ~4 MiB gallery map immediately. Profile retained copies and
   symbolication (`nsh-engine/src/symbolicate.rs`) before implementing lazy maps; exploratory map-removal runs
   changed gallery state and establish no controlled saving.
3. Attribute startup allocations: separate QuickJS context/module evaluation, UI registry construction, the
   reactive/core trees, text/font caches and GPU initialization. A TSX-versus-Rust delta alone does not identify
   QuickJS heap usage. Shader GPU creation is already lazy (`surface.rs::shader_renderer`); test first use separately.
4. A low-memory GTK path needs renderer/driver residency evaluated as well as the Rust heap. Cairo and lean
   features have measured benefits, but global renderer changes require animation, scrolling and feature checks.
   `GDK_DISABLE=gl,vulkan,dmabuf` did not materially improve the minimal Cairo result here.

Track first-frame and settled RSS, PSS, USS, process-tree memory where appropriate, image-cache costs and page
identity. Keep fresh storage and equal dimensions across comparisons; retain launch ranges and rendering failures.

## Apple truncated text measurement

`cargo test -p nsh-platform-macos --lib measure_truncated_texts -- --ignored --nocapture --test-threads=1`
measures prepared texts at 101 varying widths, the median of five sets of 2,000 measures (debug,
Apple Silicon, macOS 27.2.1, against `368061d77`):

| Text | Before (µs) | After (µs) |
|---|---:|---:|
| 1-line Latin label, tail | 5.10 | 5.11 |
| 1-line Latin label, head | 4.64 | 4.64 |
| 300 words, 3 lines, tail | 13.82 | 13.18 |
| 2-line CJK, weight 500 | 9.77 | 9.92 |
| 2-line CJK, weight 450 | 9.78 | 16.95 |
| 2-line CJK, weight 900 | — | 17.18 |

The common path still skips making a truncated line: the token's font covers U+2026 and fits the set
line's metrics. The last two cases need a height adjustment when the Latin ellipsis is taller than the
CJK fallback. CoreText on this OS takes about 300 µs to create a fresh framesetter when resolving a
variation-synthesized PingFang fallback (intermediate weights such as 450, and native weight 900);
`truncated_line_growth` avoids that ~670 µs cost by reusing `Prepared`'s framesetter for the set line,
reusing already-resolved run fonts in `line_slot` when no omitted source font elevates the line, reading
line slots from a single `CTFrame`, and lazily boxing a one-entry `Option<Box<TruncationGrowthCache>>`
(8 bytes inline on untruncated `Prepared`s) keyed by the resolved `CTFont` tuples on uniform-style texts. Standard weights preserve the native UI face at 14 pt medium. The counter's
headless trace keeps the documented 56 ops, 50 mount items and 15 nodes (789 µs commit, 3,872 µs first
frame in one run); it does not measure CoreText.

## Idle collections after text-only commits

The engine's idle cycle collection (`collect_if_idle`) runs only after commits that made or detached nodes
(`Create`, `CreateText`, `Remove`): those are what leave node cycles holding native views. Commits that only set text,
styles, props or listeners no longer schedule one; other garbage is left to QuickJS's own collections, which run as
the heap grows. With a performance monitor, what the app holds is still read every 5 s without a collection.

A macOS release app that updates a clock text once a second, sampled 30 s while idle (`sample`), before: the engine
thread busy 8.4% of a core, 62% of it `Host::collect_garbage` and 28% `Host::heap_usage` (the monitor's reading after
each collection), the app's own work about 7%. Debug CLI, headless, an app whose only change is a text set every second
(`nsh test --trace`, 8 s after the first idle wait): 8 → 1 `gc:` lines (only the one after the first mount).
`examples/counter`: unchanged, the mount's commit 56 ops / 50 mount items and one collection.

CPU of the same app idle, debug CLI on an M-series Mac (QuickJS is built at `opt-level = 3` in debug too), `nsh test`
with 25 s of steps minus the same with 1 s (`/usr/bin/time`, user + sys), two runs each: an app holding 200 000
objects (2000 conversations of 100 messages) and setting a text every second 0.83 / 0.87% → 0.21 / 0.12% of a core;
the same app without the data within noise (−0.21 / 0.08% → 0.08 / 0.21%). A collection walks every object, so what it
costs grows with what the app holds.

## Final text layouts shared by content (core)

A text whose colors the platform draws from its [`AttributedText`] (`TextEngine::draws_colors_from_text`) keeps its
final layout by content: a box that a text equal to it (colors aside, decorations included, as `SharedPrepared`
matches texts) laid out before, in a box of the same size, shows the same layout, so the text is neither prepared nor
laid out again (`MeasureCache::laid_out`, two generations of 2048 (`MeasureCache::LAYOUTS`)). A text new to the tree is still prepared in the
parallel batch; only a text whose exact box already has a kept layout takes it at layout, without a new layout. A text
that gives up its layout (its string moved to another row) puts it back. Texts with attachments, spacers or
`text-pretty` are laid out per text. During a live resize nothing is looked up or kept for a new layout, but a text
that changes its string still puts its outgoing layout back.

`bench_ticking_labels` (core, ignored): 300 labels whose values tick over 16 values, 60 commits after the mount. It
prints the time per commit and the prepares and layouts the ticks made. The mount shows all 16 values, so every value a
tick shows has its layout kept already: 0 new layouts and 0 prepares after the mount (base: every label changes on
every tick, 300 x 60 = 18 000 layouts).

Measured on the main Mac, release, one run each, with the fake engine (typesetting costs nothing, so the time shows
the core's own cost only): before = the same code with `shares_layout` returning `false`.

| | prepares | layouts | per commit |
| --- | ---: | ---: | ---: |
| before | 960 | 18 000 | 128 us |
| after | 0 | 0 | 136 us |

`text_prepares` counts every text the core prepares (batch, measuring, final layout, font fitting trials, line-height
samples, narrower lines, the empty text of a hidden block); `text_layout_shared` counts the layouts taken from the
cache. The native typesetting time saved is not measured here.

```sh
cargo test -p nsh-core --release bench_ticking_labels -- --ignored --nocapture
```

## The engine's turn under a stream of messages

The engine thread handles the message it woke for, then the messages already queued, then turns: timers, the commit,
the idle collection. It took every queued message first, so a stream that never let the queue empty (messages each
handled more slowly than the next arrived) held the turn off for as long as it lasted: no timer ran, nothing was
committed, and the ops JS queued (`Shared.ops`, each style change carrying its decoded style) grew with every message.
The idle collection was skipped too: it was only asked when the queue was empty, though `IDLE_GC_LONGEST` promises one
every 5 s to an engine that is never quiet.

Seen in an embedding macOS app that forwards a WebSocket's frames through `HostChannel`. With its window covered for a
while, App Nap slowed the engine thread enough that about 22 events a second, 7–17 ms each awake and 5–6 times that
napped, outran it. The window stopped drawing and its footprint grew by about 13 MB a second, past 1.4 GB in a few
minutes; `malloc_history` showed `Dom::push` growing a 268 MB `Vec<Op>` and 95,000 decoded styles alive. When the stream
stopped, one turn applied them all, and the buffers along the commit path kept their size (blocks of 393, 213 and
153 MB).

The loop now takes queued messages for a frame at most (`COALESCE_LONGEST`, `nsh_core::time::FRAME`) before it turns.
A quiet moment still collects only with nothing queued, but once the longest wait since the last collection is over
(`IDLE_GC_LONGEST`, `IDLE_GC_LONGEST_ANIMATING` while frames, scrolls or drags come one after another:
`Message::paces_frames`) the engine collects whatever the
queue holds (`collection_overdue`). Messages that arrive together still share a turn; nothing changes unless taking
them lasts longer than a frame, or the queue stays full past the longest wait.

Debug build, headless (`tests/engine/host_channel.rs`), `work` events of 4–5 ms each sent about every millisecond:

| | before | after |
| --- | --- | --- |
| a 10 ms timer's text committed in 600 ms of the stream | 0 | 30 (three runs) |
| idle collections in 7 s of the stream, an app with nothing moving | 0 | 1, 5.0 s in |

`examples/counter` with `nsh test --trace`, three runs each: unchanged, one commit of 56 ops / 50 mount items /
15 nodes (330–660 µs before, 320–660 µs after) and one collection.

## The performance monitor (`nsh_engine::perf`)

`PerfMonitor` collects one surface's timings for an on-screen monitor (`--fps`; the macOS backend's `fps.rs` draws it)
or an app's own tooling (`AppView::perf_monitor`), modeled on gpui-kit's `gpui-fps`. The engine thread records each
wake-up that committed (`CommitTiming`: the core's apply / render / layout / diff, and the rest as the app's code) once
`EngineControl::set_perf_monitor` installs one; the platform records its main-thread work (`record_work`), closes a
frame at each display refresh (`vsync`: a refresh in which something changed is a shown frame) and the batches'
engine-to-main-thread latency. `snapshot()` gives the rates over the last second, the distributions over the last 120
frames / commits (mean, p95, max, the share over one refresh), the engine's busy share and the process' CPU and memory
(`ProcessSampler`: `getrusage`, the physical footprint on Apple platforms, the resident set on Linux / Android). The
first frames and commits are cold and not counted. Without a monitor nothing is timed (one `Option` per wake-up and
per frame). Other platforms need only call `record_work` / `vsync` / `record_latency` where the macOS surface does and
draw a panel.

Android (`nsh-platform-android`'s `fps.rs`) logs the `nsh::fps` line iOS does, with no panel. The UI thread's work is
Java's, so `NshView` times it while `measuring`: a batch applied (`Mounter.apply`, `drain`), the native animations of a
`Choreographer` frame with their bound values (`tick`) and a scroll view's move with what follows it (`scroll`),
each reported with `Native.perfWork`; a frame callback of its own closes a frame at every display refresh
(`Native.perfVsync`, the period from `Display.getRefreshRate`). Off, the cost is one field read per batch, frame and
scroll event. `NSH_FPS` (an `nsh.env.NSH_FPS` extra from `nsh run --fps` / `nsh test --fps`) turns it on when the
view is made; the app's `setFpsEnabled` arrives as `Mounter` command kind 73; an engine started while it runs gets it
in its setup.

Commit phases and cache counters (`core/phases.rs`, `WorkCounts`, `perf.rs`, 2026-12-09, macOS arm64, against
`340f32387`): `CommitTiming::layout` is split by phase (`CommitTiming::phases`, `nsh_core::CommitPhases`: `apply`,
`components`, `flush`, `layout`, `cull`, `lists`, `text`, `commands`, `mount`), so a slow commit says where its
time went. The core cuts each commit into consecutive laps (`Core::lap`), so the phases add up to its time; the text
engine's typesetting is timed where it runs (mostly inside layout) and moved to `text`; the engine times the ops it
applies. The phases are timed only while a monitor or `--trace` reads them (`Core::set_phase_timing`), otherwise a
lap is one branch. `WorkCounts` also counts cache hits beside the misses it had (`layout_cache_hits`,
`text_cache_hits`), the class styles resolved or taken from `resolved_styles` (`style_cache_misses`,
`style_cache_hits`) and the list cells handed out to bind (`list_binds`), an add each, always on. `CommitTiming::work`
holds a wake-up's counts and `PerfSnapshot` gives each phase's distribution (`phases`) and the window's counts (`work`).
`--trace` prints two lines after each `commit:` line:

```text
perf commit: 56 ops, 559µs (list js 6µs), 50 mount items, 15 nodes
perf phases: apply 274µs, components 12µs, flush 71µs, layout 154µs, cull 0µs, lists 2µs, text 27µs, commands 3µs, mount 0µs
perf work: layouts 39 computed / 7 cached, texts 10 measured / 18 cached, class styles 0 resolved / 0 cached, 0 list cells bound
```

`printf 'await app.press("+1");\n' | nsh test examples/counter/App.tsx --trace` (debug, three runs) keeps 56 ops,
50 mount items and 15 nodes, then 10 ops and 7 mount items for the press; the phases cover all but 15–25 µs of each
commit (the engine's own work between the core's calls).

- macOS (release, Apple silicon, 1200×800 window, 120 Hz ProMotion screen; `nsh-macos-host --fps --trace` with
  scripted input (the then `--script` steps), two alternating runs of each; main-thread ms per shown frame as p50 / p95). The display link delivers
  120 Hz in every case (refresh gaps p50 8.33 ms). Before = the backend without the two drawing fixes below:

  | Scenario | Before: main p50 / p95, CPU | After: main p50 / p95, CPU |
  |---|---|---|
  | Stocks, idle (a tick every 50 ms, pulsing canvases) | 3.2–3.5 / 5.9–6.8 ms, 59–67% | 2.5–2.7 / 5.2–5.6 ms, 47–55% |
  | Stocks, scrolling the watchlist | 3.5–3.6 / 7.5–7.7 ms, 64–69% | 3.0–3.4 / 6.3–6.7 ms, 59–64% |
  | Lists grid, scrolling | 0.4–0.6 / 6.3–6.4 ms, 33–34% | 0.3–0.6 / 2.0–5.9 ms, 14–32% |
  | Animations demo | 0.2–0.5 / 0.2–0.8 ms | 0.1–0.3 / 0.2–0.6 ms |

  Single runs move by ~20% (other processes); earlier runs of Stocks without the fixes read p95 ~10.7 ms with 8–12%
  of frames over 8.3 ms. Sampled (`sample`), the main thread on Stocks is ~85% busy before and after, ~75% of it
  Core Animation drawing layers (`drawRect:` recorded ~18% → ~11%, the backing store replay the rest): the demo
  redraws its 524×340 chart canvas on every frame for a pulsing dot. Per Stocks tick the engine applies ~230 ops
  into 60–110 mount items in ~0.8–1.2 ms (`nsh trace --width 1200 --height 800 --wait 300 --duration 2000`).
  The fixes: drawing views clip to their bounds (AppKit redrew every text of a scroll view on every scroll step,
  ~150 per wheel event in Lists, ~3.5 ms each event in a debug build), and canvases out of sight are not redrawn by
  their animations.

  Partial canvas redraws (`nsh_core::canvas::DamageScan`, `docs/dev/canvas.md`): an animation of a canvas's animated
  values redraws only what the operations reading them cover (Stocks: the chart's ring ~31×31 pt of its 524×340, the
  sparklines' ~23×25 of 124×58; whole only on the ticks). With `drawRect:` this halved the main-thread frame (Stocks
  idle `main` p50 ~3.0 → ~2.0 ms, CPU ~62% → ~44%). On top of content layers drawn asynchronously the gain is within
  noise (four runs each, ABBA, presented frames by screen capture): Stocks idle window updates 75–96 /s both, `main`
  p50 ~1.9 → ~1.7 ms, CPU ~38–40% both; a test canvas (524×340: a 400-point area and line, 400 bars, a pulsing ring,
  a moving square) presented 86–117 fps before and 92–119 after, `main` p50 ~1.2 → ~1.0 ms, CPU ~17% both.

  Kept static parts (`canvas.rs` `Prefix`, `docs/dev/canvas.md`; `examples/gallery/tools/perf.py --only
  Stocks,Canvas,Animations --seconds 6`, two runs each, the display kept awake): a long static part, painted unchanged
  30 times, is kept as a `CGLayer` and its canvas drawn at once. Canvas demo idle: canvas phase 0.24–0.27 →
  0.09–0.11 ms, CPU 7–10% → 4–6%, GPU 5–6% → 0%, ~200–220 → ~106 MB; Stocks and Animations unchanged (their
  drawings are short or change every few frames, so none is kept). Tried and not kept: the layer for every drawing
  (Stocks' frame p95 ~3.3 → ~4.2 ms: its sparklines change ~15 times a second and replay faster than a layer draws),
  every canvas at once (Stocks p95 ~3.3 → ~7.5 ms, 2% of frames over a refresh: the main thread fills the screen's
  RGBA16F backing stores), 8-bit contents (canvas phase ~0.45 → ~1.6 ms).

  Canvases drawn at once unless they paint often (`canvas.rs` `Cadence`: 10 paints a second): three 340×40 line
  charts redrawn every 2 s (a menu-bar panel's) hold ~83 MB of footprint asynchronously and ~21 MB at once, with
  ~30% less CPU time over 40 s. The gallery's tour is unchanged in frame time and CPU; peak memory on the pages with
  canvases drops (Canvas scrolling ~383 → ~310 MB, Animations ~290 → ~232, Gestures ~279 → ~221).

  Small canvas animation surfaces (M2 Max, macOS 26.6.2, release, 120 Hz, 1200×800 pt Stocks; against
  `f7afd23f`, the same unmodified gallery bytecode, four interleaved 20 s runs per version after 5 s warmup,
  fresh data directories). Run the hosts with `--bundle <gallery.nshc> --window-size 1200x800 --fps --trace
  --data-dir <fresh>`. Median process CPU (100% is one core) 38.34 → 23.63%, physical footprint 152.7 →
  133.1 MB, main-thread p50 1.93 → 0.83 ms and p95 4.40 → 2.60 ms; both 119–120 fps. These are medians
  across runs; each run's frame figures are medians of the HUD's rolling 120-frame percentiles, not pooled
  frame percentiles. Live market updates seed themselves from wall-clock time, so each run has a different
  quote sequence. Short drawings can retain their background while a small source-over animated suffix
  redraws in a separate layer. Complex suffixes and long prefixes keep the existing path.

  Controls (two interleaved 12 s runs per version, same warmup): Canvas demo CPU 2.93–3.56 → 3.41–3.49%;
  a 10,000-point static path with an animated dot, CPU 7.42–8.41 → 8.39–8.99%, main p50 0.47–0.63 →
  0.61–0.67 ms. The control medians are slightly higher; these small samples do not establish a speedup
  or rule out overhead. The long-path guard preserves the existing prefix cache; an unrestricted split
  had increased geometry-scanning work.
  Fixed-clock headless `nsh test --trace` (three 1 s runs each): initial 4412 ops / 3708 mount items /
  1249 nodes; 180 update commits per version, median 124 ops / 85 items / 1249 nodes, unchanged.
  Initial commit times 4.9–6.4 → 4.9–6.9 ms, update medians 220 → 230.5 µs; the optimization is in the
  platform's painting, and these engine timings establish unchanged work rather than an engine speedup.

  List binds while scrolling (release host, 120 Hz MacBook Pro; the list scrolled by chained native
  `scrollToOffset({ animated: true })` every 300 ms, no input; each display link refresh logged with its link
  timestamp and main-thread time; three runs each, refreshes missed = link gaps of two periods or more). Before =
  four cells per turn on `Wake`; after = the viewport bound at once, the overscan paced per frame, one item per view
  part per merged frame, batches applied at frame start (4 ms), the cursor set only when it changes:

  | Scenario | Before: fps, missed, main mean / p99 / max | After: fps, missed, main mean / p99 / max |
  |---|---|---|
  | 1100 rows of 76 pt, 390×844, 6000 pt/s | 119.2–119.9, 1–12, 0.31–0.32 / 1.2 / 1.9–2.0 ms | 118.5–119.2, 12–22, 0.25–0.26 / 1.0 / 1.9–4.0 ms |
  | The same at 16700 pt/s | 119.0–120.0, 0–6, 0.51–0.52 / 1.9–2.0 / 3.2–6.3 ms | 119.7–120.0, 0–2, 0.39–0.40 / 1.7 / 3.1–4.7 ms |
  | Photos grid, 1200×800, 6000 pt/s | 118.1–120.0, 0–53, 0.30–0.34 / 0.9–1.0 / 8.5–11.3 ms | 119.8–120.0, 0–6, 0.44–0.48 / 2.2–2.5 / 4.2–5.4 ms |

  The rows' "after" runs were taken before the cursor change. Where the mouse was is not controlled: hover and cursor
  work happen only with it over the window, which may be why the grid's mean rose. The missed refreshes do not follow the main thread's time (a run missing 18% had a 0.7 ms mean): the machine was loaded
  (load average 8–29 from other processes), and one excluded run had ~100 ms stalls every 5 s with the main thread
  idle. Frames over a refresh were the Photos grid's: setting the cursor as content moved under the mouse, which
  renders its image again when the pointer is customized in Accessibility settings (45% of the main thread's
  samples). Without that, a single batch of the first tiles a scroll shows costs 4–5 ms.

- GPUI backend (`nsh-platform-gpui`; release with thin LTO, rootful Xwayland at scale 2, a focused 285×315 pt window at
  60 Hz, against the GTK backend (`GSK_RENDERER=ngl`) on the same display and bundle). `draw` is the surface element's
  prepaint and paint (the whole view tree, every frame), `frame` GPUI's whole frame with presenting (`ZED_MEASUREMENTS=1`),
  CPU the process' (both threads):

  | Scenario | GPUI: draw p50 / p95, frame p50 / p95, CPU | GTK: CPU |
  |---|---|---|
  | Photos list, three mouse flings (61 fps while gliding) | 0.29 / 0.42 ms, 0.63 / 0.89 ms, 4% | 7% |
  | Photos list, wheel notches every 30 ms | 0.23 / 0.30 ms, 0.60 / 0.87 ms, 3–4% | 4% |
  | Animations demo (three native loops) | 0.24 / 0.29 ms, 0.61 / 0.97 ms, 4% | 4% |

  An idle surface draws no frames (frames are requested only while something animates or JS asked for one). GPUI caps
  unfocused windows at 30 fps by default (`WindowOptions::inactive_frame_interval`), skipping frames in between (gaps of
  33–50 ms): NSH's own windows turn the cap off (61 fps unfocused); hosts embedding an `AppView` decide for theirs.
  Debug builds draw the Animations page in 1.5–3.5 ms.

  On the Wayland desktop (Hyprland, 3840×2160 at 144 Hz, scale 1.6; a 1500×900 pt window, unfocused, release with
  thin LTO, `nsh-gpui-host --fps` with `ZED_MEASUREMENTS=1` (`gpui.md` "Frame statistics"); `paint` is the main
  thread's per frame, `frame` GPUI's draw and present):

  | Demo | Before: fps, paint p50, frame p50 | After: fps, paint p50, frame p50 |
  |---|---|---|
  | Animations (three native loops, ~26 paths a frame) | 26, 0.62 ms, 1.07 ms | 145, 0.42 ms, 0.76 ms |
  | Stocks (live prices, sparklines, chart) | 25, 18.4 ms, 19.3 ms | 143, 1.9 ms, 2.5 ms |
  | Gestures (springs, a pulsing ring) | 26, 0.21 ms, 0.52 ms | 145, 0.17 ms, 0.35 ms |

  Before: GPUI's 30 fps cap of unfocused windows (frames 40–42 ms apart) and, in Stocks, canvases rasterized in full
  on the main thread (18 ms of every frame: ~190 new drawings a second). After: no cap in NSH's windows, canvases
  rasterized on two workers and only what animates in place (`canvas.rs`).

  Canvas animated argument batches (`canvas.rs`, 2026-11-12, Linux x86_64, Ryzen 9 7950X, against
  `9fd11f83`): the before / after setters and unchanged `DamageScan`, extracted into an isolated harness.
  Rust 1.99.1, opt-level 3, fat LTO, one codegen unit, pinned to CPU 2, no concurrent builds; four warmup
  updates, three processes with seven alternating pairs each, medians of all 21 samples per implementation:

  | Static path points | Changed slots | Argument update, before → after |
  |---|---|---|
  | 0 | 64 | 16.157 → 1.311 µs |
  | 400 | 64 | 272.069 → 5.407 µs |
  | 4,000 | 8 | 316.143 → 41.026 µs |
  | 4,000 | 32 | 1,263.803 → 41.492 µs |
  | 4,000 | 64 | 2,526.364 → 42.080 µs |
  | 4,000 | 256 | 10,262.553 → 46.824 µs |

  A canvas's animated values are applied together: at most two whole-drawing damage scans and one
  `view.changed()`, instead of up to two scans and one call per changed slot. Changed-slot storage is reused;
  one changed slot keeps a scalar predicate. Controls with one slot and 0 / 400 / 4,000 static points take
  0.0566 / 4.048 / 39.514 → 0.0563 / 3.986 / 39.279 µs (medians within 1.6%). The harness includes input
  preparation, state borrowing and slot writes, with a notification counter and supporting type shims. It
  excludes the actual invalidation walk, rasterization, workers, uploads, GPU work and presentation.

  Headless `nsh test <entry> --trace` (debug, three alternating runs per version): a canvas of 256 animated
  rectangles after 4,000 static path points keeps 287 ops / 284 mount items / 10 nodes initially, then
  0 ops / 6 items / 10 nodes and 0 ops / 5 items / 10 nodes when resized to 760×420 and 920×540. Commit
  medians are 2448 / 185 / 127 → 2490 / 171 / 140 µs. The counter control keeps 57 ops / 51 items / 21 nodes
  initially and 10 ops / 7 items / 24 nodes after `+1` (395 / 276 → 410 / 305 µs). Every mount item matches
  between versions. These are smoke checks of unchanged engine work; the optimization is in GPUI's animated
  argument writes. Native frame-time and process CPU/GPU changes have not been measured.

The dev profile builds `quickjs-jit-sys` and `taffy` with `opt-level = 3`, so debug timings are meaningful too; release uses fat LTO (the published distribution thin LTO over 16 codegen units: `docs/dev/tooling.md` "Releases").

- Linux (GTK 4, release; a 1896×1030 window on a 120 Hz headless Hyprland output, NVIDIA; `--fps` readings and the
  host's threads' CPU from `/proc`, 20 s runs). Before = main as of `8ff7b9f6` (GSK's Vulkan renderer, canvases
  replayed into a Cairo recording surface on every change):

  | Scenario | Before: fps, frame p95, CPU | After: fps, frame p95, CPU |
  |---|---|---|
  | Stocks (live prices, sparklines, chart, a tick every 50 ms) | 75–87, 17–21 ms, 82–85% | 117–120, 5–6 ms, 31–32% (29% at 1200×800) |
  | Canvas demo | 118–120, 6–11 ms, 17–23% | 120, 2.6–4.4 ms, 5–10% |
  | Animations demo | 66–85, 21–25 ms, 73% | 120, 2.0 ms, 12–13% |

  Every page of the gallery draws its frames in under 8.3 ms at p95 (`examples/gallery/tools/perf.py`). On Stocks
  the GL renderer alone gave 116 fps at 62%; the canvas rasters (tiles, partial redraws over the kept static part,
  canvases out of sight waiting) took it to the rest. What is left is GSK's rendering (~12% of the main thread: GL
  commands for the damaged areas), Cairo's rasterizing (~8%, strokes most of it: the chart's full redraw on every
  tick costs ~1.7 ms, a sparkline's pulse ~21 µs) and the engine (~5%: the demo's market in JS, canvas recording,
  layout). `fillRect` / `fillText` after a long path set it aside once instead of copying it out and back per
  call: a 400-point line then 240 bars, 840×340, 1.68 → 0.63 ms (`cargo test --release -p nsh-platform-linux
  bench_rects_after_a_path -- --ignored --nocapture`). Memory: visiting a demo again adds nothing; the first visits
  grow by bounded caches (decoded images, up to 128 MB) and libraries loaded on first use (WebKitGTK).

- Windows (Win32 / Direct2D, release; i7-13700KF, RTX 3060 Ti, a 1200 × 800 point window on a 4K 144 Hz display at
  150%; `--fps` readings through `nsh test --target windows --fps`, 4 s per scenario). Before = this branch with
  only the monitor added (every canvas whose animated value changed recorded again in full; every view pushed a
  content clip; every child of a scroll view drawn):

  | Scenario | Before: fps, frame p95, over one refresh, paint / canvas per frame, CPU | After |
  |---|---|---|
  | Stocks | 144, 8.2–8.8 ms, 11–28%, 4.4 / 1.8 ms, 87–98% | 144, 6.6–6.9 ms, 3–5%, 2.7 / 0.3 ms, 52–71% |
  | Canvas demo | 144, 2.7–5.0 ms, 0–1%, 2.2–2.5 / 0.21 ms, 30–32% | 144, 2.6–2.7 ms, 0%, 2.0–2.4 / 0.08 ms, 28–50% |

  Stocks re-recorded ~3100 canvases a second (its 22 sparklines and the chart, on every pulse), 280 ms of the main
  thread; recording only what follows the first animated operation takes that to ~26 ms (the sparklines erase their
  left edge with `destination-out`, inside the head). What is left is drawing the whole window on every refresh
  (~690 views; text ~0.6 ms of it, `EndDraw` ~0.05 ms). CPU readings vary by ±10 points between runs on this machine.

  Partial frames (`docs/dev/windows.md` "Partial frames": a frame draws the changed views' areas over the kept back
  buffer of a `FLIP_SEQUENTIAL` swap chain, once, in a clip of up to 24 rectangles, and presents them with `Present1`),
  same setup. Before = the whole window drawn on every frame:

  | Scenario | Before: frame p95, over one refresh, paint per frame, CPU | After |
  |---|---|---|
  | Stocks (~34 changed views a frame) | 6.6–6.9 ms, 3–5%, 2.7 ms, 52–71% | 3.7–4.3 ms, 0–1%, 1.4 ms, 36–43% |
  | Animations demo | 2.6 ms, 0%, 2.3 ms, 32–40% | 1.0 ms, 0%, 0.9 ms, 20–28% |
  | Canvas demo | 2.6–2.7 ms, 0%, 2.0–2.4 ms, 28–50% | 0.95 ms, 0%, 0.8 ms, 21–26% |

  Drawing each area in a pass of its own (up to 6) was tried first: Stocks' paint only went 2.7 → 2.2 ms, the
  passes each walking the tree and the merged areas covering ~30% of the window.

  Canvas paints that cannot change pixels and slot-indexed canvas damage (`docs/dev/canvas.md` "Partial redraws"),
  release, base `f0b4659e` (the baseline built from that commit in a detached worktree), i7-14650HX, RTX 4060
  Laptop GPU, 2560 × 1600 at 240 Hz and 150% scale, a 1200 × 800 point gallery window. Six alternating
  baseline/new runs per side (`examples/gallery/tools/perf.py --nsh <binary> --only Stocks,Canvas --seconds 4
  --size 1200x800`, the logs kept by an external collector), each cell the median of the per-second phase means
  and the nearest-rank p95 of the per-second p95s over the pooled seconds (`n`):

  | Scenario (n before / after) | Phase | Before, mean / p95 | After, mean / p95 |
  |---|---|---|---|
  | Stocks idle (18 / 18) | canvas | 0.475 / 2.080 ms | 0.460 / 2.140 ms |
  | Stocks idle (18 / 18) | paint | 4.350 / 9.010 ms | 4.405 / 9.180 ms |
  | Stocks scroll (77 / 78) | canvas | 0.480 / 2.300 ms | 0.480 / 2.250 ms |
  | Stocks scroll (77 / 78) | paint | 4.360 / 9.120 ms | 4.400 / 9.210 ms |
  | Canvas idle (18 / 18) | canvas | 0.050 / 0.100 ms | 0.050 / 0.070 ms |
  | Canvas idle (18 / 18) | paint | 0.510 / 0.690 ms | 0.500 / 0.740 ms |
  | Canvas scroll (26 / 29) | canvas | 0.060 / 0.100 ms | 0.060 / 0.100 ms |
  | Canvas scroll (26 / 29) | paint | 1.055 / 2.540 ms | 1.030 / 2.620 ms |

  Both gallery demos hold their rate (240 fps in the Canvas demo; Stocks' live feed keeps it at a median 186–189
  fps both sides) and the phases move within run-to-run noise: the gallery does not draw Flow's comet, the
  workload this targets (48 strokes per flowing connector, about three quarters of them at alpha zero at a
  typical step), and the Canvas demo's pulsing ring animates its radius, so its damage keeps the conservative
  full scans. The flow document is measured after Flow's pin advances. Headless
  `nsh test examples/gallery/App.tsx --trace` is unchanged: 3174 ops / 3169 mount items / 859 nodes in the first
  commit and 11 ops / 0 items / 859 nodes in the second, with every item line equal between the binaries (the
  bundle is 2 110 929 bytes from both). The scripted light and dark screenshots of the gallery's home page are
  byte-identical between the binaries (SHA-256 `6a3568db…` light, `b24d354d…` dark).

  Off-damage own painting, lazy box geometry and current-frame cache retention (`docs/dev/windows.md`
  "Partial frames"), release, the same host and a 1200 × 800 point gallery window, base `f0b4659e`
  (the detached worktree's binary). Three alternating baseline/new runs per side
  (`examples/gallery/tools/perf.py --nsh <binary> --only Stocks,Canvas --seconds 4 --size
  1200x800`, the logs kept by an external collector); `n` is the pooled seconds, each cell the median
  of the per-second means and the nearest-rank p95 of the per-second p95s:

  | Scenario (n before / after) | Phase | Before, mean / p50 / p95 | After, mean / p50 / p95 |
  |---|---|---|---|
  | Home idle (9 / 9) | paint | 4.40 / 3.60 / 7.79 ms | 3.16 / 2.55 / 7.01 ms |
  | Home idle (9 / 9) | canvas | 0.47 / 0.24 / 2.20 ms | 0.37 / 0.23 / 1.51 ms |
  | Home scroll (40 / 39) | paint | 4.60 / 4.06 / 8.38 ms | 3.66 / 2.73 / 8.77 ms |
  | Stocks idle (9 / 9) | paint | 4.54 / 3.88 / 9.35 ms | 4.52 / 3.84 / 9.59 ms |
  | Stocks scroll (41 / 38) | paint | 4.64 / 4.03 / 9.43 ms | 4.13 / 3.44 / 9.10 ms |
  | Canvas idle (9 / 9) | paint | 0.52 / 0.51 / 0.77 ms | 0.45 / 0.44 / 0.60 ms |
  | Canvas scroll (14 / 14) | paint | 1.07 / 0.57 / 2.69 ms | 1.04 / 0.51 / 2.65 ms |

  The gallery's home index gains the most: its cards are non-clipping parents with children, so an
  off-damage card no longer paints its background, border and shadow (paint's mean −28% idle, −20%
  scrolled). Stocks' idle paint barely moves because its pulsing sparklines sit inside every visible
  card's own box (the card is in damage); scrolling improves its mean by 11%. Frames per second are
  unchanged or better (Home idle median 191 → 218, Stocks scroll 181 → 195, Canvas 240 both sides)
  and commits are identical (17 / 18 / 49); CPU readings move by ±10 points between runs and are not
  used to judge this change. The decoration cache does not reach its 96 MiB limit in the gallery, so
  current-frame retention is covered by its unit tests rather than these runs. A nine-patch outer
  shadow was tried and rejected: Direct2D's blur moves its faint outer tail by one alpha unit when
  the destination shape's extent changes, so sliced pixels cannot equal the whole-box bake (the
  measurement and the two fixes tried are in `windows.md` "Partial frames"); outer shadows keep the
  original bake.

  Headless `nsh test examples/gallery/App.tsx --trace` is unchanged: both binaries bundle
  2 110 929 bytes; 3174 ops / 3169 mount items / 859 nodes in the first commit and 11 ops / 0 items /
  859 nodes in the second, with every item line identical (only timings differ). The scripted light and
  dark screenshots of the gallery's home page, the Styles demo (cards and shadows) and the Canvas demo
  are byte-identical between the binaries: home `6a3568db…` light and `b24d354d…` dark, Styles
  `ca47dbd1…` / `6e754557…`, Canvas `1d189674…` / `26ebaf3e…`. A resized viewport (777 × 523) is not
  comparable byte for byte: shots a second apart in one run differ by 17 064 pixels (new binary) and
  18 093 (baseline) of 965 448, the resized frames keep repainting, so the resize evidence is visual
  only and the partial-frame BGRA tests cover the drawing.

- Tailwind containing blocks, font-relative lengths and intrinsic text sizes (PR #323 follow-up, Linux,
  debug counter trace against `70254f80`): first commit 656 → 674µs, press commit 313 → 312µs;
  both runs produce 56 ops / 49 mount items / 21 nodes initially and 10 ops / 7 mount items / 24 nodes
  after `+1`. Single runs establish unchanged work counts; timings are a smoke check, not a benchmark.

## Terminal frame budget

The terminal budget is **apply + draw p95 below 4 ms per frame at 200 × 60 Cells**, in a release build.
The ignored host test follows the `bench_gallery_scroll` pattern:

```sh
cargo test --release -p nsh-tui-host --test host bench_terminal_scroll -- --ignored --nocapture --test-threads=1
```

It loads a pinned copy of the former terminal gallery's `LongList` and `Page` layout (500 rows, dark palette,
from revision `945be71d`, retained in `tests/fixtures/performance/LongList.tsx`), then a DataTable with
10,000 rows and 24 columns, through `AppView`. Each workload scrolls by three rows per frame, reversing every
100 frames. It discards 20 warm-up frames and measures 240 frames with a 16 ms wait between frames for engine
work. Loading, bundling and waits are outside the samples. Median and nearest-rank p95 cover apply + draw;
phase means identify apply, draw and flush costs. It prints mean bytes and changed Cells per frame, then fails
if either workload exceeds the p95 budget. The flushed buffer must show the initial content and then scroll
away from it, so an empty screen cannot establish a baseline.

The backend is ratatui's `TestBackend`; the same diff also passes through `CrosstermBackend` into memory to
count its encoded bytes. Those include cursor and style escapes, and the monitor's line. The reported flush
cost includes this test transport and encoding, not a terminal emulator, SSH or a real stdout write. The live
monitor measures the real writer. Apply + draw excludes the monitor's formatting, ratatui's diff and flushing.

| Workload (200 × 60 Cells) | Apply + draw median / p95 | Apply / draw / flush means | Bytes / Cells per frame |
|---|---|---|---|
| Terminal Long list, 500 rows | 1.144 / 2.242 ms | 0.128 / 1.177 / 0.193 ms | 3,674 B / 959 Cells |
| DataTable, 10,000 × 24 | 1.103 / 2.592 ms | 0.169 / 1.189 / 0.205 ms | 7,446 B / 1,052 Cells |

Measured on Apple M6 Max, macOS 27.0.1, on the `tui-backend` branch after the terminal's surfaces, borders and
focus bands, 240 frames each: both workloads pass the budget. Drawing each surface's fill, frame and marks raised
the Long list's draw from 0.474 to 1.177 ms; the DataTable's fell from 1.765 to 1.189 ms.
Tickets changing terminal rendering, input or layout
bring before / after runs of this command on the same machine and workload, plus the existing `nsh test --trace`
commit timings and mount-item counts. An unchanged workload and profile are essential for comparing results.


## Terminal idle CPU

```sh
cargo test --release -p nsh-tui-host --test host bench_terminal_idle_cpu -- --ignored --nocapture --test-threads=1
```

This ignored benchmark runs in an isolated scenario process and starts the actual host binary on a private
100 × 24 PTY with a static Text app. The scenario watchdog and runner deadline cover setup and cleanup; their
process costs are outside the sampled host PID. It
runs once with the monitor hidden and once with `--fps`, lets startup and the idle HUD update settle for two
seconds, then measures five seconds. CPU is the child's user + system CPU time divided by elapsed wall time
(percent of one core), read through `proc_pid_rusage` on macOS or `/proc/<pid>/stat` on Linux. It reports terminal
bytes during the same window, requires zero bytes and CPU below 2%, then sends SIGTERM and requires exit within
one second. The separate lifecycle regressions close the PTY and check that the process exits, rather than
measuring a disconnected process that should no longer exist.

| Static app, 100 × 24 Cells | Idle CPU, one core | Bytes in 5 s |
|---|---|---|
| Monitor hidden | 0.003% | 0 |
| `--fps`, after idle update | 0.003% | 0 |

The reported incident was 10–45% CPU per orphan after a tmux terminal was killed, with SIGTERM unable to end it.
Source inspection found crossterm's default Unix read loop retrying EOF/EIO without returning to the host's
shutdown flag. The fix selects its bounded reader, checks terminal lifetime, and makes input/output cancellable.
The macOS debug host suite passes, including the one-second signal, hangup and full-output shutdown checks.
Measured on Apple M6 Max, macOS 27.0.1, revision 4799709f. Repeat the same command
before and after future scheduler or transport changes; the CPU sample excludes startup and termination.

## TUI development startup

Measure development compilation separately from host rendering:

```sh
cargo test -p nsh-cli bench_dev_startup -- --ignored --nocapture
```

The ignored benchmark runs the unchanged counter and gallery three times, splitting hot bundling,
script/source-map assembly and QuickJS bytecode compilation. It checks that compilation produces bytecode;
it reports timings rather than imposing a machine-dependent startup threshold. The hot update goes out once
bundling and the script are done, before the bytecode compiles (`DevServer::publish_hot`), and a rebuild of
the same script compares it instead of compiling; the benchmark prints both.

Linux x86_64, debug, revision `889872685`, three runs after building the CLI and TUI host:

| App | Hot bundle | Script / source map | Bytecode |
| --- | --- | --- | --- |
| Counter | 8.6–14.5 ms | 0.12–0.13 ms | 0.54–0.94 ms |
| Gallery | 1,014–1,059 ms | 82.8–83.3 ms | 70.9–72.3 ms |

Gallery produces 2,330,102 source bytes and 11,103,922 bytecode bytes. Hot development includes the demo
modules in the initial script even though the gallery executes their factories when first shown.

Separately, `target/debug/nsh run examples/<app> --target tui --trace --port 18973` on a private
200 × 60 PTY (three fresh processes, existing builds, terminal queries unanswered) reached visible
Counter content in 629–635 ms and Gallery content in 1,864–1,899 ms. The TUI host's Cargo freshness
check took about 288 ms. Gallery's engine first frame was about 77 ms: 3,172 operations,
2,202 mount items, 997 nodes. These are local development measurements, including CLI preparation,
not release-host startup numbers. Initial compilation and terminal query handling are separate costs;
repeat on the reported command and machine before attributing a longer startup to rendering.

Startup feedback: the CLI previously redirected output before app preparation, suppressing Cargo's spinner
and crate status throughout a cold build. It now keeps preparation visible and opens the diagnostic log
immediately before launching the TUI host. A private-PTY Gallery run with the change showed build progress
at 52 ms, build completion before alternate-screen entry, and Gallery content at 5.436 s (including host
recompilation). This verifies feedback during a build, not a startup speedup. The CLI integration test
checks startup output and host-diagnostic isolation in ordinary and verbose modes.

## macOS consecutive child appends

Measured on an Apple silicon Mac on 2026-11-09, debug, baseline `36b91689c` versus the
foreign-subview scan fast path. Three runs per size, medians, same Background priority:

| Children | Before wall / CPU (ms) | After wall / CPU (ms) | Wall speedup |
| --- | --- | --- | --- |
| 100 | 41.071 / 40.526 | 12.591 / 12.596 | 3.3x |
| 1,000 | 3031.449 / 2985.785 | 128.552 / 128.141 | 23.6x |
| 8,600 | 215400.935 / 213106.725 | 1142.230 / 1129.177 | 188.6x |

The isolated harness precreates a plain parent and children, then times repeated
`NshView::insert_before(parent, None)` calls on a detached AppKit hierarchy and checks the final
child count. CPU is process user + system time, not utilization. Creation, engine work, layout
and drawing are excluded. Containers with hosted views or identifier-tagged backdrops retain
the conservative scan. This removes redundant sibling scans; it does not establish that all
AppKit mounting work is linear.

The separate `NSH_MOUNT_BENCH_ONLY=1` native integration workload measures initial load to the
native hierarchy. At 8,600 rows it showed no improvement: release 3903.0 → 3960.3 ms, debug
18103.7 → 17985.3 ms (three-run medians). Most initial insertions specify a sibling and do not
use the append path. These are not first-paint timings. GPU/power and engine trace item counts
were not measured; interactive-priority execution was unavailable in this session.

## macOS leaf list clear and reorder

Measured on an Apple silicon Mac (jason-macmini-lb) on 2026-11-26, debug, `7f72e2385`
against the change that compacts a parent's leaf list once per batch and orders it from its
layers when read. `NSH_LEAF_BENCH_ONLY=1` (`tests/native/mount.rs`, `leaf_bench`) mounts n texts
with no listener (#2066 leaves: layers in their parent's leaf layer, no `NSView` in the
hierarchy) in one plain view, then reverses them, adds one in front and clears them; each step
is timed until the leaf layers show it. Three runs per size, medians, run through the hub's
interactive launcher (normal priority). Main thread CPU in milliseconds, wall time in brackets.

| Leaves | Step | Before main CPU (wall) | After main CPU (wall) |
| --- | --- | --- | --- |
| 1,000 | clear | 9.5 (14.8) | 6.5 (11.8) |
| 4,000 | clear | 79.3 (133.3) | 29.5 (83.1) |
| 8,000 | clear | 275.6 (471.2) | 75.3 (272.6) |
| 1,000 | reverse | 44.2 (58.7) | 37.4 (51.3) |
| 4,000 | reverse | 273.2 (457.6) | 158.0 (340.5) |
| 8,000 | reverse | 842.4 (1538.3) | 372.8 (1064.5) |
| 8,000 | mount | 627.7 (773.9) | 620.9 (764.1) |
| 8,000 | prepend | 80.0 (97.2) | 79.5 (97.1) |

Before, each leaf that left scanned and shifted its parent's list (`retain`) and each insert
searched it for `before`: clearing or reordering n leaves was O(n²) on the main thread. Clear is
now linear on the main thread. What remains of reverse grows with n² outside the platform: a
`sample` of the 8,000-leaf reverse shows the engine's keyed `match_children` (`Iterator::position`
over the old children per key). Only the platform changed, so the mount batches and their item
counts are the same before and after.

## Windows painter culling

Measured on Windows 11 on 2026-11-13, release, Intel Core Ultra X9 388H, Intel Arc B390 at 60 Hz;
v0.5.0 `f4d68f7f` against the Windows painter culling change (each view culled by its own area
against what the window and the clips of the views around it leave visible, `display: none`
subtrees left out at their top, paint records of left-out subtrees forgotten). `nsh test --fps`
readings once a second, two runs each. The scenario's 1200 × 800 window holds a 1500-row column
that does not clip, two panels of 1000 rows kept mounted with `display: none`, and a clipping
scroll view of 1500 rows, scrolled 3000 points down and back. Fields are milliseconds (mean of
the readings' means; median of the p95s; largest max); CPU is the process' share sampled once a
second.

| Revision | Readings | Paint mean | Paint p95 | Frame mean | Frame p95 | Frame max | CPU |
| --- | --- | --- | --- | --- | --- | --- | --- |
| v0.5.0 | 16 | 4.17 | 4.93 | 3.62 | 4.89 | 7.34 | 21% |
| This change | 16 | 2.71 | 3.58 | 2.33 | 3.57 | 4.45 | 16% |

The two runs of each revision agree within 0.2 ms. fps reads 57–60 on both while scrolling, so
it does not separate them: at 60 Hz this scenario's frames fit either way; the cost per frame
does. The `display: none` part measured alone reads 3.83 / 3.15 (paint / frame mean); the
stale-records part was not measured alone, as what it fixes shows when panels move or shrink
and this scenario moves nothing. CPU differs by −4.5 points between revisions, about one
standard error of its own spread (3–37% within one run): this bench shows no CPU difference
either way; paint and frame times are what it resolves.

## Windows memory while minimized

Measured on Windows 11 on 2026-12-08, release, 24 logical processors, NVIDIA GPU; `examples/tasks-rs` started without
activation, 6 s after its first frame, then minimized (`SW_SHOWMINNOACTIVE`) and read 5 s later. Private working set
is what Task Manager's Memory column shows; working set includes shared DLL pages.

| Revision | Shown: private WS | Shown: WS | Minimized: private WS | Minimized: WS | Private bytes |
| --- | --- | --- | --- | --- | --- |
| Before | 14.6 MB | 58.0 MB | 14.5 MB | 61.0 MB | 58.4 MB |
| `app::release_process_memory` | 14.6 MB | 58.0 MB | 0.4 MB | 1.3 MB | 57.3 MB |

Restored, the window draws its frame at once and holds 13 MB until it touches more. An animating window (a canvas
drawn every frame and 40 rows updated each second) resumes at the same CPU after a restore. About 36 MB of the private
bytes are the GPU driver's writable image sections (`nvwgf2umx.dll`, `nvgpucomp64.dll`), which any Direct3D device
brings; the app's own private regions are about 22 MB committed. The TSX build of the same app (`nsh package
examples/tasks --target windows`) reads 15.8 MB private working set shown, QuickJS included.

## Plot data updates

A data update records each mark's canvas once, in the pass that reads the new rows; with `motion.update` once more
when the domain's move ends. `a_data_update_records_each_mark_once` (`crates/nsh-base/tests/base/plot.rs`) holds
that for a grid, an area and a line over rows that grow by one and move the y domain on each update. Before, each
canvas recorded twice per update, four times with `motion.update`.

`cargo test --release -p nsh-base --test base bench_plot_update -- --ignored --nocapture` times the update turn
(the press that swaps the rows, the commits and the layout events after it) of the same plot over 10,000 rows with
a y axis, 100 updates, Mac mini (Apple Silicon): median 1.105 → 0.713 ms, 6 → 3 drawings per update; with
`motion.update` 1.081 → 0.617 ms, 6.03 → 3 drawings. Mount items per update: 60.6 → 60.6, 76.9 → 76.1.

Lines and areas with more rows than the plot has device pixel columns draw only as finely as the screen shows them;
the hover and the dots keep every row, and sparser series draw as before. The same benchmark (10,000 rows on a 300 pt
plot at 1x) then takes 0.606 → 0.231 ms per update, 0.569 → 0.234 ms with `motion.update`. `cargo test --release -p
nsh-base --test base bench_plot_dense -- --ignored --nocapture` times the update turn of a 256 pt plot on a 2x screen
with a smooth line and a smooth band, and counts the operations of the drawings it mounts. Mac mini (Apple Silicon),
medians of seven alternating runs:

| Rows | Update turn | Drawing operations per update |
| --- | --- | --- |
| 200 | 0.023 → 0.021 ms | 820 → 820 |
| 1,000 | 0.093 → 0.078 ms | 4,020 → 4,020 |
| 10,000 | 0.911 → 0.337 ms | 40,020 → 9,813 |
| 100,000 | 9.808 → 1.975 ms | 400,020 → 10,860 |

## Drag and drop per frame

A drag inside the app (`core/drag.rs`) resolves the destination under the pointer on every move and, about once a
frame (16 ms), steps the scroll view or list near whose edge the pointer is and resolves again. Nothing runs while
no drag is in progress. `cargo test -p nsh-core --release --lib per_frame_cost -- --ignored --nocapture`
(`core/tests/drag.rs`) holds a drag 4 points above the bottom edge of a scroll view of 2,000 destinations, each with a
horizontal scroll view of its own (10,004 nodes, 2,001 scroll views), for 300 frames while it scrolls. Linux x86_64,
release:

| | Median | p95 | Max |
| --- | --- | --- | --- |
| Move (resolve) | 94 µs | 102 µs | 117 µs |
| Tick (auto-scroll step + resolve) | 168 µs | 188 µs | 304 µs |

Within the 8.3 ms frame of a 120 Hz display. A tick looks at the scroll views (listed once per drag and again only
when nodes come or go) and the destinations (their page origins from the core's cached measure), not at the tree.

## Canvas drawings from the painter to the platform

A canvas's drawing goes from the painter to the mount batch without being copied on the way: `Op::Draw` carries the
painter's shared drawing, the core keeps that one, and a new recording is compared with what the canvas shows once
(and not at all when it is the same drawing), so an unchanged one sends nothing and changes nothing. The only copy
left is the one the platform gets when the drawing paints with its view's style (`Drawing::painted`), built in one
pass; the recorded drawing stays as it is for the next change of style. `canvas_draw_tests.rs`
(`crates/nsh-core/src/core/`) holds that for the painter's and the app's drawings.

`cargo test --release -p nsh-core --lib bench_canvas_redraw -- --ignored --nocapture` times an update of a canvas
drawing a line painted with its view's color (the press, the element's attributes, `Op::Draw` and the commit), Mac
mini (Apple Silicon), median of five alternating runs, 1-minute load ~10 (others building):

| Drawing | Before | After |
| --- | --- | --- |
| 10,000 ops, another line | 0.087 ms | 0.043 ms |
| 100,000 ops, another line | 0.917 ms | 0.448 ms |
| 10,000 ops, the same line again | 0.035 ms | 0.035 ms |
| 100,000 ops, the same line again | 0.351 ms | 0.359 ms |

One canvas mount item per changed update and none per unchanged one, before and after. The plot update above
(`bench_plot_update`, same runs): 0.794 → 0.746 ms, with `motion.update` 0.792 → 0.754 ms; 3 drawings and 60.6 /
76.1 mount items per update both.

## Canvas shadows: falling notes (macOS, Android)

`examples/bench/falling-notes` draws a piano roll's notes on a Canvas every display frame (`roundRect` + `fill`, notes
of different lengths), with a glow on every note (`shadowBlur = 16`, `shadowColor` = the note's color) or without,
about 40 notes in view (simple) or 160 (dense): the scene of a third-party comparison with Flutter (December 2026)
that found Canvas shadows costly. `bench.test.tsx` plays the four modes for 10 s each while `--fps` logs;
`android_bench.py` reads `gfxinfo`, `/proc/<pid>/stat` and `meminfo` per mode on Android.

macOS (MacBook, Apple M3, 120 Hz, macOS 27.2, `nsh test examples/bench/falling-notes --target macos --release --fps
-v` with the CLI built at the dev profile, which builds the host at that profile too: the `nsh-*` crates
unoptimized), 1280 × 800 window, medians of the per-second readings, main at `2fe9976dd`, 1-minute load ~10. The
host's profile changes the absolute numbers, so compare runs of one profile only:

| Mode | fps | process CPU | memory | main-thread drawing (drain p50) |
| --- | --- | --- | --- | --- |
| glow, simple | 119 | 26% | 229 MB | 0.98 ms |
| glow, dense | 66 | 78% | 256 MB | 13.5 ms |
| flat, dense | 119 | 31% | 218 MB | 1.12 ms |
| flat, simple | 119 | 22% | 222 MB | 0.70 ms |

Glow, dense misses half the frames: the shadow cache (`nsh-platform-apple/src/canvas_shadow.rs`) keys each shape's
exact path, the 160 notes differ in length, and the 128 entries thrash. With every note one length the same run holds
119 fps at about 45% CPU.

Android (emulator `sdk_gphone64_arm64`, Android 14, 2560 × 1600, host GPU; packaged release): every mode runs at
34–41 fps with the RenderThread at ~100% of a core, so the emulator measures HWUI's GL forwarding more than the
canvas; it still shows what the glow leaves behind. After the glow modes, `dumpsys gfxinfo` lists 167.6 MB of
scratch render targets (3,390 entries) in Skia's GPU cache, against a 196.6 MB budget: `Paint.setShadowLayer` makes
HWUI blur each shadowed shape in an offscreen render target of its own, a moving shape makes new ones every frame,
and the cache stays at its budget, churning, even after the glow is turned off. This is the memory (480–550 MB) and
the dropped frames the comparison reported on devices.

## Cross-platform baseline sampler (`bench.py`)

`examples/gallery/tools/bench.py` measures fresh processes from outside, in one versioned format (`nsh-bench/1`,
`<out>.json` plus `<out>.csv`), next to `perf.py` (per-page frame rate through `nsh test`), `android_perf.py` (per-page
`gfxinfo` frames, `am start -W` and `meminfo` of the packaged gallery on an Android device) and `memory.py` (smaps by file):

- `startup --runs 10`: one new process per run; `window_ms` is when the compositor maps a window of the process tree
  (Hyprland), never a test handshake. First presented frame and interactive are `null`: nothing outside the app
  observes them yet.
- `run --rounds 5 --seconds 30 [--action <cmd>]`: process-tree CPU (utime+stime over wall time, 100% = one core) and
  memory (Linux: summed `smaps_rollup` RSS / PSS / USS in MiB, GPU excluded), with the sampler's own CPU reported.
- `size name=path ...`: file or directory bytes.

Every process runs in its own group and is killed with its descendants (SIGTERM, then SIGKILL) after each sample;
timeouts, exits and leaked processes stay in the samples and the summary counts them apart. Tests:
`python3 examples/gallery/tools/bench_test.py`. Compare optimizations with alternating A/B runs on the same machine.

## macOS runtime size

`nsh-macos-app`, stripped (`strip -o`), arm64. Measured on a Mac mini with the repo's release profile (fat LTO, one
codegen unit) against `bcb84f154`, so before and after differ only by the change; the shipped runner is built
differently (below). "Code" is `__text`, attributed by crate from `nm -n` sizes and `c++filt` (Rust v0 names).

| Build | Before | After | Change | Code before → after |
| --- | --- | --- | --- | --- |
| Default features | 44.86 MB | 43.50 MB | −1.35 MB (−3.0%) | 32.78 → 31.48 MB |
| `--no-default-features --features js,svg` | 25.38 MB | 24.59 MB | −0.79 MB (−3.1%) | 19.40 → 18.63 MB |

Where the code went: `nsh_base` −553 KB and `nsh_core` −180 KB (one copy each of `Owner::run`, `create_root`,
`batch` and `untracked` instead of one per closure); `naga` −206 KB, `usvg` −91 KB, `rustls` −79 KB, `tiny_skia`
−42 KB and the image decoders −68 KB (`opt-level = "s"`); `curve25519_dalek` and its siblings exist once
(ed25519-dalek 3 only).

What is left, by crate, with default features: `nsh_core` 7.2 MB (`element` 4.5 MB: closures made per component and
inlined into their reactive wrappers, `reactive::erased` ×1496 and `Compute::run` ×1084 about 1 MB each), `nsh_base`
5.6 MB (`rich_editor` 1.8 MB, `editor` 0.7 MB, `text_view` 0.5 MB, `plot` 0.4 MB), `core`/`alloc`/`std`/`hashbrown`
4.3 MB, the JS engine and its standard library 2.9 MB, `naga` and `wgpu` 1.6 MB. Outside `__text`: `__eh_frame`
2.9 MB and `__gcc_except_tab` 1.5 MB (unwinding is kept: the JS bridge catches panics), `__const` 4.4 MB.

The shipped runner differs from these builds: `cargo xtask dist` builds it without LTO and with 16 codegen units, so
`nsh package` can link it again from its link kit with only what an app imports (#1644). The nightly `b36c783` runner
is 53.72 MB (`__text` 37.5 MB, `__eh_frame` 4.8 MB): the fat-LTO build of a nearby commit (`bcb84f154`, above) is 8.9 MB smaller, but
leaves no per-crate objects for the kit.

That last part does not hold on macOS: the kit of a fat-LTO runner (one codegen unit) is the one object LTO makes, and
ld64 drops a part an app does not import from it as from per-crate objects, since each function is an atom of its own
(`.subsections_via_symbols`). `cargo xtask dist` now builds the macOS arm64 runner that way. Measured on a Mac mini
against `ffedff7ab`, stripped: the runner with every part 53.33 → 43.54 MB (−18.4%), relinked with the core only (what
`examples/counter` imports) 31.81 → 27.26 MB (−14.3%); the kit 187 → 75 MB; relinking takes about a second either way.
The relinked fat-LTO runner starts and runs a packaged app. Linux and Windows still build theirs without LTO.

`examples/counter`, packaged by the nightly `b36c783` CLI (`nsh package --target macos`, built from source with the
features the app imports, no link kit installed): 31.05 MB stripped, `__text` 22.2 MB. The editor, plots, shaders and
math are gone; `nsh_core` (5.7 MB), `nsh_base` (2.1 MB), the JS engine (2.4 MB) and fonts/shaping/SVG stay, and so do
`html5ever` (0.14 MB) and `markdown` (0.17 MB), although `TextView` itself is not linked: they are not optional
dependencies of `nsh-base`, and a path outside the gated parts still reaches them (not traced yet).
