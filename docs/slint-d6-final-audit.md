# D6.9 — final editor audit

## Scope and evidence

D6.8e accepted 26/26, including the two-WPT dialog, direction, units, read-only behavior, regression checks and local release build. D6.8 is closed (39/39, 40/40, 37/37, 43/43, 23/23, 26/26 for a, b, c.1, c.2, d, e). D6.9 is not a new feature stage. This audit follows P09–P17 and the associated editor parts of P02/P06/P22 in `slint-migration.md`. Baseline reconstructed from `FoxyXplorer-experiment-slint(3).zip` and 43 ordered patches through D6.8e, including corrective patches; user acceptance reports are the evidence for local execution. This is a source inventory and a targeted safety audit, not a fresh native run or a claim that every combination of input, platform, data and settings has been tested. The user's live Git tree and compiler are not available here. Final local evidence and the incomplete Iced comparison are evaluated in the closeout below; D6 functional migration is accepted with explicit follow-ups, not a certification of full release parity.

## D6.9a — editor inventory and protection/ID audit

| Contract | Iced reference | Slint implementation and prior acceptance | Remaining boundary |
|---|---|---|---|
| P02 map tools and gestures | `canvas/map.rs`, `app/update.rs` KeyPressed/SelectTool | `desktop.slint`, `foxy-desktop.rs`, `desktop_context.rs`; Q Pan, S object selection, D source vertices/saved Area, T draw, F freehand, W WPT, C circle, R polygon, temporary Pan, context menu | Native focus and Command on macOS, DPI on other platforms D8 |
| P06 editor reference actions | `canvas/map.rs`, `ui/modal.rs`, grid/Wiki/coordinate helpers | `desktop_grid.rs`, `desktop_context.rs`, `desktop_waypoint_properties.rs`; node and Wiki-WPT copy, coordinate parse/projection, current declination | Final settings/source-service parity D8; no new projection or grid algorithm |
| P09 track/WPT properties | `ui/modal.rs`, `app/update.rs` property messages | `desktop_properties.rs`, `desktop_waypoint_properties.rs`; D5/D6.5/D6.6; transactional preview, naming, colors, styles, category, elevation, azimuth, coordinate precision, file provenance | User palette and final settings D8; 1–256 px rendering/editing range, finite safety cap |
| P10 lists and object selection | `ui/panel.rs`, `app/update.rs`, `canvas/tracks.rs` | `desktop.slint`, controller and selection/label layers; D5/D6.2; filters, reorder, visibility, fit, object copy/delete | Drag autoscroll, confirmation presentation, final design D8 |
| P11 source editing | `canvas/map.rs`, `app/update.rs` source point/track handlers | `desktop_drawing.rs`, `desktop_map_vertices.rs`, `desktop_vertex_layer.rs`, controller; D6.6/D6.7; T/F, D, edit context, four structural key commands, merge/split | No ordinary-track intermediate insertion or WPT mouse drag in audited Iced; strict S/D scope, explicit multi-track editing only |
| P12 table | `TrackListState`, `ui/modal.rs`, `update_track_list` | `desktop_tracklist.rs`, `desktop_tracklist_bench.rs`, separate window; D6.3/D6.4; source rows, selection, center, split/stitch, outside grid, deletion/links | Cross-platform owner/focus/Alt+Tab; final scrollbar polish; long-session benchmark repeat |
| P13 areas and measurement | `area.rs`, `circle.rs`, `canvas/tracks.rs`, `app/update.rs`, `ui/modal.rs` | `desktop_areas.rs`, `desktop_drawing.rs`, WPT projection/measurement and common renderer; D6.5/D6.8 | No separate ruler in audited Iced; extreme XYZ geography remains limited; approximation of polygon area unchanged |
| P14 simplify and cleanup | `domain/simplify.rs`, `app/recovery.rs`, `ui/recovery.rs` | `desktop_drawing.rs`, `desktop_cleanup.rs`, `desktop_inspection.rs`, `foxy-core`; D6.4 ordinary cleanup, D6.6 configurable DP, Ctrl+R | D6.4d.2 accepted with 8 deferred cases; expert interactive workflow deferred explicitly, read-only opt-in panel retained |
| P15 search | `global_search.rs`, `ui/global_search.rs` | `desktop_search.rs`, `desktop_garmin.rs`, common coordinate/object search; D5/D6.2 | Recheck navigation/focus, stale responses in final smoke test; no new search algorithm |
| P16 sessions | `session.rs`, `app/update.rs` | `desktop_session.rs`, `desktop_autosave.rs`, import/export, v3 common codec; D5 plus each D6 roundtrip | Production profile paths D8, live sync metadata behavior D7 |
| P17 history | `undo.rs`, `app/update.rs` | Shared `foxy-core::undo` plus controller; D5 and per-operation acceptance through D6.8 | Repeat mixed edits and 50-step history checks, live synchronization/history integration D7 |
| P22 editor input | `app/update.rs` KeyPressed, `ui/panel.rs`, `ui/modal.rs` | Slint map/list focus scopes, native TrackList, modal shields, RU/EN shortcuts, existing CLI | Remaining general settings, --perf UI parity, system dialogs and platform acceptance D8 |

Map menu inventory checked against `canvas/map.rs` and `desktop_context::Menu`: WPT coordinates/properties/project/remove; ordinary track coordinates/add WPT/properties/TrackList/Clean/Fit/Split/Edit/remove; Area edit/convert plus shared actions; reference coordinates/named WPT; bare map coordinates/add WPT; Wikimapia info/open. Disabled split endpoints, protected destructive actions and invalid areas remain unavailable. Menu dispatch revalidates the live target; split and conversion capture exact source identity. The sidebar carries copy, properties, TrackList, clean, fit, coordinate formats and the applicable context edits; tool/whole-object operations are in their existing panels. No new tool or hidden network action introduced by this audit.

Three residual safety gaps in the older Slint adapter paths, fixed here:

1. `WaypointEdit` previously treated `FileSource::Synced` as read-only but ignored `sync_waypoint_slots` (including locally sourced objects recorded in a managed slot). Capture that protection on opening properties, check the live slot for field/category callbacks and again before commit. No change to ordinary WPT editing or new drafts. Rejected edit changes neither live object, centers nor history. Existing source Arc identity guard remains.
2. The existing common `Batch::apply` replaces full-field duplicate GPX/WPT records in place, keeping the ID but changing provenance. A protected WPT could thus be replaced through an old import path. Stage the existing algorithm on temporary Arc vectors (no extra deep geometry copy), using the existing exact comparison/order/skip/load-all policy. If Replace would replace any live protected waypoint, refuse the entire package before installing vectors, IDs, centers or history. Status explains to repeat the import with Skip or Load all. An explicitly added independent duplicate is allowed with a fresh ID. Do not change the shared service or Iced behavior; actual network synchronization and policies remain D7.
3. New drawing/WPT/Area/split paths already reserve IDs from both managed-slot maps. Older import and copy paths only reserved live object IDs. Reuse a single controller floor (shared core allocator plus managed slots) across creation, import, copy, deletion, merge and portable/checkpoint snapshots. Reject exhausted IDs without mutation; when merging with a stale legacy counter, reserve the removed high ID before shrinking the vector. The session codec and slot maps are unchanged. Undo retains the monotonically advancing counter. Do not reinterpret a saved managed slot or start a sync service.

Update stale `--help` text to describe the actual editor. No changes to Iced, core, renderer, Slint UI markup, formats, Cargo.lock, dependencies or Android. Five new regression tests: read-only managed WPT editor, late slot protection on commit, copy/snapshot reservation including exhaustion, merging with a stale counter, atomic protected import rejection (Synced and managed local), ordinary Skip/Load all and untouched source bytes. Existing duplicate and local editing tests still apply. Local compilation and the user's acceptance are pending; there has been no live FoxySync test.

## Intentional differences / deferred decisions

- D6.2: hit tests use original geometry, independent selected overlays; no auto-expansion of D scope. D6.7b.2's unrestricted search was explicitly removed in b.2.2. S or explicit sidebar/context selection determines editable track scope. D edits only vertices within it. Ctrl+A cannot expand the scope in D. Open TrackList restricts map point editing to its own selected track. Explicit multi-track editing is an agreed extension, not a claim of Iced parity.
- D6.5: WPT coordinates changed in Properties, not mouse dragging; no separate ordinary WPT clone command found. Projection inputs validated immediately in both fields in Slint; bearing range [0,360), not normalization of invalid input; source colors inherited, new ID reserved only on success. Metadata preserved on coordinate no-op. No time/symbol/timezone fields invented.
- D6.6: canceled drawing stays outside session/history; 2.2 m default and shared 0.1–10 m DP tolerance, temporary preference placement; source continuation intentionally clears old time/elevation as Iced. Width capped at 256 logical px rather than unbounded Iced input. Preserve larger imported width values in data.
- D6.7: transactional drag, outgoing bearings from moving vertex to both neighbors; preview budget 2048 vertices is display only; no ordinary-track vertex insertion. Preserve old segment breaks when splitting at a vertex in both interfaces. Close affected TrackList when split changes its meaning.
- D6.8: save circles/polygons with separate drafts; same geometry algorithms, no implicit draft conversion; one Area edit transaction and outgoing polygon-edge bearings. Missing declination/coincident WPT gives unavailable bearing, deterministic measurement direction when no click order. Preserve existing XYZ extent/antimeridian limitations; not a new geographic model.
- D6.4d.2: 21/29 accepted, 8 deferred by user: UAV recognition/transfer endpoints, suspect-point selection without deletion, isolated join suggestions, no mixing of review types, auto-open TrackList on review, map/table review agreement, edit review selection. User reported UAV recognition failing in stable Iced too, cause unknown; not established as Slint regression. No algorithm redesign or expert interactive features now. Read-only `--cleanup` remains opt-in. D6.2e protected FoxySync removal also deferred to D7.
- D7: actual synchronized source/slot lifecycle, dismissal, external arrivals while drafts/history exist, protocol compatibility and network tests (plus kits, FoxyDrop and FoxyUpload). D6.9a is only offline prevention, not certification of that lifecycle. D8: native owner/focus, Wayland/X11/Windows/macOS, visual parity, settings, profile migration, release and performance follow-ups. No new mobile acceptance.

## D6.9a.1 — WPT roundtrip duplicates and import folder

User reported that GPX-origin WPTs edited and saved as WPT could re-import without a conflict, and that loading another session did not update the initial geodata picker directory. D6.9a's 16 local checks were marked passed. The existing common full-field comparison already excludes `FileSource` (including path and read-only state) and ID, for both import and Append. Actual GPX/WPT files from the user's report were not provided. Source audit confirms additional roundtrip differences: WPT text spelling/escaping, elevation in tenths of a foot, UTC decoding to centiseconds and derived recording timezone. A new conservative in-memory comparison reuses the actual WPT encoder and reader and the existing import field conversion, not an arbitrary epsilon. Incoming WPT imports compare the existing record's exact or serialized fields against the actual incoming record; GPX imports retain their prior policy. WPT+ compares full matches including the serialized representation, then retains the existing same-name/coordinate replacement and unrelated-record append policy. Source is never a comparison field. Real differences, explicit timezone/offset, presence of measurements, symbol and visibility remain distinct; do not match lossy CP1251 substitutions. Conflict detection, Skip no-op prediction and apply use the same matcher. No change to writers' bytes or format. The existing D6.9a atomic protection/ID/history policy remains in effect; shared WPT import and Append also affect Iced/FoxyUpload.

The Slint import picker now reads the live restored/manual kit path every time: existing `10-Tracks`, otherwise valid kit root, otherwise existing last picker directory. No folder creation, profile or session format changes. If no valid kit or remembered folder exists, use native default. Five new tests cover actual GPX->modified WPT->import/Append, source independence, genuine changes and higher precision WPT, current kit priority/fallback, and Slint no-op Skip plus protected Replace after roundtrip. User acceptance: D6.9a.1 passed 19/19, including actual WPT duplicate and Append behavior, kit picker behavior, the three requested test suites and both release builds. D6.9b results and the closeout follow below.

## D6.9b — final combined local validation

D6.9b adds only a Linux measurement runner, not new product behavior. Preserve the existing D6.1/D6.3g/D6.4b harnesses, sample counts, algorithms, fixture codec, scales and DPI. No Rust code or runtime dependency changes. The previous D6.9a and D6.9a.1 accepted tests/builds need not be repeated solely because the shell runner and documentation changed. If the code was changed locally after acceptance, rebuild/retest the relevant packages before comparison. From the workspace root:

```sh
cargo build -p foxy-core --example hit_bench --release --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
cargo build -p foxyXplorer --release --locked
bash foxy-slint/tools/editor-bench.sh
```

The new runner creates a fresh directory, records executable hashes, commit/worktree information, OS/CPU/rustc, and runs `hit_bench` in two separate processes (100001 and 1000001 vertices = 100k and 1M edges), then `foxy-desktop --tracklist-bench` in three fresh processes (30k/100k/1M source points), each with `--tracklist-fixture`. It writes complete `report.txt` plus individual phase logs. A missing successful hit oracle, non-release TrackList run, missing table/vertex invariants, failed executable or missing fixture prevents the final `D6.9b headless: status=ok` marker. The three synthetic fixtures are hashed after generation. Headless measurements are CPU/index/model/raster measurements, not end-to-end UI or GPU timings. The source point arrays, cache sizes and workloads are unchanged from prior stages.

### Previous reference (same workloads, not new D6.9b results)

The earlier D6.4b user-provided `report.txt` (header D6.3g headless; vertex extension present) contains the following medians in milliseconds on the user's Ryzen 7 2700X, Linux x86_64, rustc 1.99.1. Compare exact labels and sample counts in the full logs, not unrelated Iced counters or arbitrary thresholds. `outside_grid` is a single exhaustive pass with four grid nodes, not a median. RSS is a whole-process checkpoint, not a heap allocation estimate.

| Metric | 30k | 100k | 1M |
|---|---:|---:|---:|
| cold_table_and_first_view | 1.370 | 3.725 | 36.200 |
| scroll_one_row | 0.00750 | 0.00752 | 0.00753 |
| random_view_jump | 0.10506 | 0.10618 | 0.10597 |
| select_all | 6.222 | 16.483 | 249.543 |
| shift_range_all | 3.838 | 12.534 | 224.103 |
| outside_grid (elapsed) | 65.800 | 219.119 | 2219.025 |
| vertex prepare (single) | 1.163 | 3.825 | 38.796 |
| vertex_overview_white | 5.658 | 9.424 | 61.485 |
| vertex_detail_white | 7.433 | 5.285 | 53.123 |
| after_table_drop HWM (KiB) | 18896 | 38692 | 260448 |

Table row model remains 16 bytes/point plus fixed-size formatted cache in that prior run. The old exhaustive outside-grid pass and all-selected operations are already known to be relatively expensive; distinguish a repeat of that behavior from a new regression. Use distributions (median/p95/max), invariant results and memory checkpoints, not a single lucky trial. If a substantial difference is found, rerun with the same machine/backend and conditions before deciding whether it is a regression. No new measured values are claimed here.

### Native comparison — synthetic data only

After headless completes, copy the exact printed GUI command, e.g.:

```sh
bash foxy-slint/tools/editor-bench.sh gui REPORT_DIRECTORY 1000000 both
```

Use the actual generated directory instead of REPORT_DIRECTORY. Optionally select `30000` or `100000`, and `slint` or `iced` for an individual repeat. The helper requires a complete headless report and verifies fixture hashes before and after each GUI process. It creates a new writable session copy, isolated XDG config/cache/data/state, working directory and temporary directory for each app. Slint opens the copy with `--session`; Iced restores a separate copy from `config/foxy/session.foxy` and runs with `--perf` (Iced has no `--session` CLI). Close each normally before the next. The original fixture files are not passed to either app. The helper does not alter networking, system display settings or production profiles. It is not a security sandbox: use only the generated kit-free synthetic sessions, never open real kits/sessions or enable service connections from the isolated profile. Iced requests OSM tiles automatically, so run both with the network disconnected and confirm the prompt; do not compare one app with live tiles and the other offline. If offline testing is impractical, run the headless phase and record GUI comparison as pending rather than changing the network automatically.

Each GUI run produces `gui-report.txt` in the printed profile directory, with terminal output, executable/fixture hashes, exit status, and GNU time `-v` whole-process peak RSS when available. This includes native backend, caches and any edits; it is not GPU memory or an identical allocation trace. Save the Iced performance-panel Copy report text separately; the terminal log alone does not capture that panel. Slint's `FOXY_TRACKLIST_PERF=1` enables its existing table and vertex preparation/raster logs. `--img-perf` is specific to active Garmin IMG and does NOT give comparable general XYZ/empty-map frame timings. Iced MapProgram draw calls are not FPS. Compare observed input responsiveness, actual geometry completeness and process RSS under the same scenario; only compare timing counters with the same definition. Do not equate timer ticks, CPU raster, GPU work or displayed frames. A successful process exit does not mean the manual GUI checks passed.

Manual scenario, once in each app (same logical map viewport, scale/DPI, initial zoom and flags; record any unavoidable differences):

1. Open the 1M-point fixture, observe startup and complete line rendering. Pan left/right and zoom in/out repeatedly, then repeat the same route at warm cache. Note stalls or stale/partial geometry; record observed viewport and DPI, desktop/backend, and cold/warm conditions.
2. Select the track via S; open TrackList and scroll at beginning, middle and end. Select all, clear, select one row, center it on map. Check row numbering and selected geometry, including the empty segment boundary. Close/reopen TrackList.
3. Zoom in until individual source fixes are distinguishable. Use D to move one selected vertex a small amount; confirm and Undo/Redo. Clear selections; verify D never expands Slint's editable scope. On a copied fixture, try changing a property and a structural operation, then Undo. Test canceling a new draft and an existing Area edit (create an Area first if needed). No need to drag a million selected points.
4. Save the test session inside the printed test profile's `work` directory; reopen it. Check geometry, styles, selection/history behavior and continued responsiveness. Close normally. Record any errors or notable delays and the Iced performance-panel report. If possible note RSS at open, after selection and after editing in addition to the peak.

Real-session comparison: separately, on an existing disposable copy of a representative session with an identical local basemap/viewport, repeat the same pan/zoom and edit sequence in both release apps. Keep ordinary working files and original geodata read-only for this experiment; do not use Append/overwrite or live sync. This helper deliberately does not launch arbitrary real sessions because their metadata can reference real external files. For Garmin IMG only, use Slint `--img-perf` and Iced `--perf` in their corresponding diagnostic modes; compare only metrics of the same meaning and report unavailable metrics explicitly. If a matched real session is unavailable, state that rather than claiming quantitative parity. No real geometry, paths, credentials, actual kit, session files or private logs need to be sent back. Return the synthetic `report.txt`, two synthetic `gui-report.txt` logs, Iced's copied synthetic diagnostic text and brief observations; real-session observations may be anonymized. Do not upload the fixture directories or generated session files.

Acceptance criteria: core oracle, table/vertex invariants, functional smoke, mixed edits and Undo/Redo, session roundtrip and comparison with prior measurements. Results and unconfirmed checks are recorded below. The current headless harness is single-track: it does not establish worst-case multi-track selection/move or extreme-area latency, presentation FPS, GPU memory, or cross-platform native parity. Those and the already enumerated recovery/sync/release debts remain separate. D6 is not certified just by passing the shell runner; Iced remains the working reference until D8 release acceptance.

## D6.9b.1 — closeout and measured baseline (2026-12-15)

Evidence: user-provided D6.9b `report(1).txt` (171 lines) and native Iced failure log, plus the user's manual observations/checklist. Linux 7.3.8-1-cachyos x86_64, AMD Ryzen 7 2700X, rustc 1.99.1; reported HEAD `e2cb4fe`, tracked worktree modified. The headless report records executable hashes. This is the tested local build, not a claim that HEAD alone reproduces it. No new native execution or Rust compilation was performed by the author of this documentation patch.

### Headless results

Both hit-index runs have `line=ok vertex=ok marquee=ok clear=ok status=ok`, with zero warm reprojections. All three release TrackList and vertex-raster runs report `invariants=ok`; the combined runner ends with `D6.9b headless: status=ok`.

| Hit index metric (median ms, unless stated) | 100001 points / 100k edges | 1000001 points / 1M edges |
|---|---:|---:|
| cold_line_including_projection | 2.466744 | 19.744287 |
| warm_line | 0.007570 | 0.061655 |
| warm_vertex | 0.005690 | 0.047945 |
| warm_vertex_marquee | 0.004280 | 0.037464 |
| reference_full_line_scan | 0.796078 | 8.027207 |
| index_estimated_mib | 2.047 | 16.376 |

Warm line lookup is approximately 105x and 130x faster than the corresponding reference full-scan median in these synthetic workloads; this is not an end-to-end UI speedup. The index estimate excludes source geometry.

| Metric (median ms unless stated) | 30k | 100k | 1M |
|---|---:|---:|---:|
| cold_table_and_first_view | 1.418537 | 3.756192 | 36.474959 |
| scroll_one_row | 0.007540 | 0.007595 | 0.007550 |
| random_view_jump | 0.106650 | 0.106405 | 0.105865 |
| select_all | 6.486026 | 17.264182 | 252.138606 |
| shift_range_all | 4.129191 | 12.479153 | 228.736007 |
| outside_grid (single elapsed) | 66.866973 | 218.289651 | 2216.222064 |
| vertex prepare (single) | 1.167818 | 3.848541 | 38.519945 |
| vertex_overview_white | 5.579188 | 9.624059 | 62.294203 |
| vertex_detail_white | 7.109064 | 5.568458 | 53.889851 |
| after_table_drop HWM (KiB) | 19696 | 39528 | 262532 |

Model bytes/point remain approximately 16, formatted cache remains 128 rows (all three runs). The 1M-point HWM is 256.38 MiB for the headless process including prior selection/edit trials, not GUI RSS. Compared with the D6.4b reference above, 1M-point cold table + first view changes +0.76%, select-all +1.04%, shift +2.07%, outside-grid -0.13%, vertex preparation -0.71%, white overview/detail raster +1.32%/+1.44%, HWM +0.80%. No substantial regression is apparent in the measured workloads. The 30k/100k measurements likewise retain the prior order of magnitude; do not infer statistical equivalence from single runs. Full selection/shift, selection projection after reopening, and outside-grid remain known optimization candidates, not newly introduced failures.

### Native comparison and decision

The user marked the Slint interaction checks complete and reported that all was smooth. Iced aborted on selecting all points in TrackList at 100k points, so the complete native matched scenario did not finish. WGPU 27.0.1 reported `Device::create_buffer`, label `iced_wgpu.triangle.solid.vertex_buffer`: requested 536870912 bytes (512 MiB) exceeds the permitted 268435456 bytes (256 MiB). The process was terminated by signal 6. The supplied GNU time log reports maximum RSS 863972 KiB (843.72 MiB) for the interrupted Iced process. This is a buffer-size validation failure, not proof of exhausted total GPU memory. The exact Iced allocation path has not been separately investigated. The independent Slint raster marker architecture avoids the same interface triangle-buffer construction in that path.

Do not label the Iced test passed, require another larger Iced run, or treat its interrupted RSS as comparable with Slint headless HWM. Complete matched GUI memory/FPS comparisons, the Iced performance-panel report, and a completed real-session quantitative comparison are unavailable in the supplied evidence; no numerical Slint-vs-Iced speedup or GPU memory ratio is established. The user report and passing Slint tests establish a useful stability comparison, not release-wide proof. The user-facing text reports a failed Iced run even though checklist controls were marked; the failure takes precedence.

Decision: accept D6.9b headless and Slint smoke, and close D6 functional migration with the interrupted legacy Iced comparison explicitly deferred. Do not repair the departing Iced rendering backend as a prerequisite to D7. D6.9a.1 passed 19/19; the two local release builds and requested tests had passed before this documentation-only closeout. Carry forward the eight D6.4d.2 checks, expert recovery, actual FoxySync lifecycle, remaining native/platform and visual/release acceptance, long-session and extreme multi-track/area performance. Iced remains the functional reference for supported operations; do not claim its large-table path is stable. This closeout is an assistant-proposed migration decision, not an assertion of additional user test results.

### D7 entry

Follow the existing P18–P21 inventory in `slint-migration.md`: D7a kit download (HTTP/FTP handoff, progress/cancel/error and file policies); D7b FoxyDrop (local HTTP, explicit start/stop, QR and safe arrival/import); D7c FoxyUpload (FTP, PLT/WPT/WPT+, progress/cancel, OS credential store); D7d FoxySync (pairing/roles, compatible encrypted exchange, conflict/dismissed/slot lifecycle, external changes and history, protection and shutdown). Subdivide these as needed for local acceptance; do not start a service automatically, alter a wire/file format or expose credentials. D7 must reuse the actual existing Iced service behavior and common services rather than duplicate protocols. Real phone/server/two-peer tests remain local. No D7 implementation is included in this documentation-only patch.
