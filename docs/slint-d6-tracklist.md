# D6.3 - TrackList migration contract and progress

Status: D6.2 accepted (150/151 checks; manual FoxySync removal check deferred to D7). D6.3a audit complete; D6.3b shared data model implemented, pending local build and acceptance. No TrackList window in Slint yet.

## D6.3a - Iced reference inventory

Audited sources: `foxy/src/main.rs` (`TrackListState`, `TrackRowData`, fixed row geometry, virtual ranges, link/join counters and tests); `foxy/src/ui/modal.rs::view_track_list_modal`, HDOP formatting and scrollbar tests; `foxy/src/app/update.rs::update_track_list`, `sync_tracklist_selection`, `finish_tracklist_selection`, stale-table refresh, guards and keyboard dispatch; `foxy/src/ui/panel.rs` and `foxy/src/canvas/map.rs` entry points; `foxy/src/area.rs::context_items`; `foxy/src/canvas/tracks.rs` marker and crosshair drawing; `foxy-core/src/domain/track.rs` geometry operations; `foxy/assets/translations.json`; `docs/user-guide.md`, section TrackList. Where guide and code differ, the current code is the migration reference.

### Entry points and window

- Toolbar LIST button with exactly one selected non-Area track; context menu on track list and on map (specific track ID). Ordinary imported polygons are eligible; explicit `AreaKind` polygons/circles are not. Synced non-Area tracks are viewable but editing is blocked by the dispatcher. Do not conflate hidden, synced and Area restrictions.
- Iced uses a draggable modal inside the main window, title includes track name, point count and total cached distance; Close and X, Escape. Slint will use a separate resizable window as agreed. Opening for a new ID must not leave the former table's selection/commands active.
- Header and body share exact column widths; horizontally scroll together, footer commands on a horizontally scrollable row. Iced row height 28 logical px, gap 1, body height up to 400, overscan 8 each side, min table width 980, modal max width 1240. The independent scrollbar rail is 20 px and thumb has a 20 px minimum; endpoints reach the exact beginning/end, hides when content fits, drag canceled on focus loss. Those values describe Iced, not mandatory final Slint visual sizes. For Slint use bounded visible rows, not a per-point widget or model string array. Avoid precision loss in long scroll ranges (e.g. 1M rows with a 29 px step exceeds exact f32 integer resolution).

### Exact eleven-column contract

| # | Iced translation key / header | Data and formatting | Missing or boundary behavior |
|---|---|---|---|
| 1 | `#` | One-based global point number in storage order | Continuous across segments |
| 2 | `msg_0123` / Seg | One-based original segment number | Empty segments consume a number but no row |
| 3 | `msg_0200` / latitude | Source latitude f64, 6 decimals | No writeback or projection |
| 4 | `msg_0201` / longitude | Source longitude f64, 6 decimals | No writeback or projection |
| 5 | `msg_0124` / Alt(m) | Source elevation, m, 1 decimal | Blank if None |
| 6 | `msg_0125` / Date | Local date, DD-localized abbreviated month-YY | ASCII hyphen if None |
| 7 | `msg_0126` / Time | Local HH:MM:SS | ASCII hyphen if None |
| 8 | `msg_0127` / Dist(m) | Haversine distance from previous point in same segment, m, 1 decimal | 0.0 on first point; not cumulative |
| 9 | `msg_0128` / KPH | Distance / positive elapsed seconds * 3.6, 1 decimal | 0.0 on first point, missing timestamp or nonpositive interval |
| 10 | `tracklist_gps_speed` / GPS km/h | Recorded `speed_m_s` * 3.6, 1 decimal | Em dash if missing, negative, nonfinite or overflow; recorded zero is 0.0 |
| 11 | HDOP | Receiver HDOP, 2 decimals | Em dash if missing, negative or nonfinite; recorded zero is 0.00 |

- Date and time use `geoio::time::parts_local`, local offset at the original timestamp (DST), `msg_0339` through `msg_0350` localized month labels. No time conversion in stored source data. Keep arithmetic/formats identical, including the legacy computed-speed fallback, not a fabricated receiver measurement.
- HDOP bands: [0,2) green; [2,5) default text; [5,10) yellow; [10,20) orange; >=20 red; missing/invalid default. Contrast is adjusted to actual selected/unselected row background via `foxy-core::measurement_color`. Presentation, never a filtering criterion.
- Title total is `cached_distance_m`, integer m below 1000, otherwise km with one decimal. Domain recomputation excludes inter-segment jumps; table does not sum rounded cells or include implicit polygon closing edges.

### Selection, navigation and map relation

| Existing behavior | Migration requirement / stage |
|---|---|
| Open with previous selected vertices; first selected source row centered. Otherwise retain scroll when reopening same ID | D6.3c-d/D6.4 |
| Click replaces this track's selected points only, preserves points of other tracks | D6.3d |
| Ctrl/Cmd toggles a point and sets anchor; Shift has precedence and adds inclusive range across sections, retaining anchor; if no anchor add clicked row | D6.3d |
| Up/Down moves from anchor (first row if none), clamps at ends, reveals without forced recenter; Shift extends one point per step | D6.3d |
| Ctrl/Cmd+A selects all rows of the table's track. Existing Iced Ctrl+D clears global map selection and table anchor | D6.3d-f; keep intended semantics explicit in separate window, do not let Ctrl+A trigger global object selection |
| Table selection adds owning track to map selection, updates markers and last point; close table removes forced markers/crosshair but retains map selection | D6.4 |
| Map draws all eligible source point markers for table's visible track, independent of selected-points tool; crosshair at last clicked original vertex | D6.4 |
| Undo/Redo, replacement of exact Arc revision, deletion, conversion to Area, session change refresh/close table and clear stale point indices | D6.3f |

Existing Iced maintains incremental selected-link and adjacent-section join counts so buttons do not scan all selected points on every scroll. Adjacent sections must actually be consecutive and nonempty; do not jump across empty segments. Core `Selection` is authoritative; one-based Iced row numbers are display-only. Slint must use `VertexRef` zero-based source indices and session/revision guard before delayed commands. Geometry edits should rebuild snapshot and clear obsolete indices; no point selection/history updates on scrolling.

### Footer and edit command inventory

| Iced command | Exact current behavior / guard |
|---|---|
| Center / `msg_0129` | 1 point: pan without changing scale; >1: fit selected coordinates with 100 logical px on each side, Iced scale clamp 0.1..10000, can zoom in or out; no geometry edit. Crosshair uses anchor. D6.4 adapt to XYZ camera. |
| Split / `msg_0130` | Split *segment* at `last_clicked` (not a new track). Only interior source point; shared boundary point copied into both segments. Recompute statistics; clear obsolete selection. Guide says first selected; actual handler uses anchor. |
| Stitch / `msg_0131` | Exactly two points, last of a segment and first of immediately following segment. Merge segments; remove second boundary sample if distance strictly less than 1.5 m, otherwise retain both; recompute statistics. Different from Join below. |
| Outside grid / `msg_0132` | Replace table selection with points whose nearest grid node is >500 m using current declination; no grid -> empty table selection. No geometry change. |
| Delete / `msg_0075` | Remove selected source points; connect remaining neighbors within original segment. |
| Delete and split / `msg_0484` | Remove selected points and leave gaps; retained consecutive runs form segments, including singleton runs; empty segments discarded by domain operation. |
| Break / `break_track_links_button` | Break edges between adjacent selected points in original section, keep all points; line tracks only, non-Area and non-synced. Alt+Delete in table. |
| Join / `join_track_links_button` | Join selected last/first points of adjacent sections with no deduplication; keep all samples; line tracks only, non-Area and non-synced. Alt+Backspace in table. |
| Close / `msg_0133`, X, Escape | Close table, clear overlay-specific presentation; not a geometry edit. |

The separate map command `SplitTrackAt` (split into two tracks) is not TrackList's Split, and remains D6.7. Existing domain operations `remove_selected_track_points`, `break_selected_track_links`, `selected_segment_joins`, `join_segment_links` must be reused. Extract segment split/stitch helpers later rather than duplicate. Each valid structural edit is one shared Undo entry, recomputes stats, keeps original file source and track ID, clears stale source indices. A rejected/no-op or read-only command must not create history. Current Iced uses dispatcher protections (including keyboard); Slint also check sync slot metadata per D6.2/D7, not merely button state. Table cell values are read-only in actual Iced; no inline cell editing, sorting, per-row context menu or clipboard row export handler was found in the audited table. The user plan also mentions editable available fields and clipboard; treat them as explicit prospective extensions (do not claim existing Iced parity for them or silently remove from plan). Define safe semantics before adding them; coordinate text rounding must never alter data. Preserve existing context-menu opening paths.

## D6.3b - shared data model

`foxy-core::tracklist::TrackTable` owns the exact existing `Arc<Track>` snapshot, prefix offsets and a contiguous array of two f64 metrics per original point. It does not duplicate the original coordinates, elevation, timestamp or receiver measurements, store row strings, or mutate the source. It allocates 16 bytes per point for metrics (two f64 values) plus `usize` per section and sentinel (estimated capacities exposed by `estimated_bytes`, not process RSS). Row-to-vertex lookup uses upper bound on offsets and handles leading/middle/trailing empty segments. Vertex-to-row lookup uses constant-time offsets. `rows_in` materializes the requested range only; `rows()` is sequential O(points + segments), no full row array allocation. `matches_geometry` verifies ID and shared allocation, in addition to controller session/permission checks. Formatting of all 11 cells, title distance and HDOP classification is shared; local-time provider, localized labels and theme remain in adapters. The Iced adapter now consumes this model in its existing virtual table and uses the existing stricter full Arc revision comparison to refresh after metadata/history changes. No behavior changes to selection, viewport, rendering, edit handlers, file format or history are intended.

Eight new core tests cover empty sections, bidirectional source index mapping and bounds, empty tracks, per-segment measurements, formatting and raw precision, geometry revision/metadata changes, a 100001-point bounded row request and memory estimate, title distance, HDOP/receiver validation. Existing Iced virtual row, centering, incremental selection, and receiver formatting tests remain. Local Rust compilation/tests are still required.

## D6.3c - first native TrackList window

D6.3a-b accepted locally: all 29 checks passed, including existing Iced edit operations and tests. D6.3c adds the read-only Slint view (`ui/tracklist.slint`, `src/desktop_tracklist.rs`). Map context action TrackList is now enabled for non-Area tracks, including imported ordinary polygons. Sidebar context and a single-selected-track button use the same ID-based dispatcher. Hidden tracks can be opened from the sidebar; FoxySync tracks can be viewed but no edit commands are exposed. Opening, scrolling and closing do not change Selection, camera, geometry, origin or history.

The secondary native Window uses the existing event loop (show/hide, not a nested run). Only one table is open; requesting another eligible track reuses the window and resets scroll for new geometry. All 11 original columns use the shared TrackTable formatter, the same month labels and historical local-time provider as Iced. Header and body share the same 1024 logical px column widths and the header follows the horizontal content offset; a standard virtual ListView supplies native vertical/horizontal scrollbars and only instantiates visible rows. RowModel implements Slint Model with lazy row_data and a 128-slot direct-mapped cache of formatted strings; there is no per-source-point GUI model vector. Theme changes use the shared HDOP contrast correction for the exact opaque row surfaces. Locale changes replace the formatted row model but reuse the table metrics. A geometry revision rebuilds the model and resets scroll; metadata-only changes keep the metrics. The title/statistics follow the current track. On explicit session replacement, removal/conversion of the target or application shutdown the table closes; explicit Close/native X set a flag, and the next GUI tick releases the controller's strong reference. Minimizing is not a close. OS-dependent activation, scroll restoration and complete lifecycle/history/permissions will be finalized in D6.3f.

Five new adapter/controller tests cover original formatting, empty sections and empty tracks, bounded cache/random jumps on 1,000,001 points, locale and HDOP colors, revision and target guards (including large IDs). Existing map-menu tests now expect TrackList to be enabled for an ordinary track and absent for Area. Rust/Slint compilation and live window testing remain local. The table deliberately has no row selection or structural edit buttons yet: D6.3d-e will use the shared Selection and source-index/revision checks. No new dependencies, formats or changes to Iced/Android.

## D6.3c.1 - Linux application identity

D6.3c: all 37 checklist items passed on the user's system; additional regression reported: the Wayland Alt+Tab switcher treats TrackList as a separate application. Both windows already belong to the same process and event loop, but no explicit XDG application ID was configured. On Linux the desktop entrypoint now initializes Slint's backend without overriding the renderer environment and sets the common `foxy-desktop` app ID before creating either window. `--help` remains headless. Keep the experimental ID distinct from the Iced `foxyxplorer.desktop` during coexistence; align the ID with the final Slint desktop entry at D8. No new dependencies, features, or lockfile changes. Windows/macOS initialization is unchanged.

This is application grouping, not a native transient/owner relationship. Wayland compositors may still enumerate individual top-level windows in a window-based switcher. Winit 0.30's raw parent window attribute does not support Wayland and would create a confined child on Windows/X11, so do not use it as an interchangeable native owner API. Keep TrackList non-modal and independently resizable. Do not mark it always-on-top, hide it, force XWayland, or require compositor-specific rules. Verify shared app ID and actual switcher grouping locally; if the symptom persists, distinguish app grouping from window-based switching and track native transient/owner integration as a separate lifecycle issue before closing D6.3f.

References: Slint 1.19.1 `set_xdg_app_id` (https://docs.rs/slint/1.19.1/slint/fn.set_xdg_app_id.html); Wayland xdg-shell `set_app_id` (https://wayland.app/protocols/xdg-shell#xdg_toplevel:request:set_app_id). Diagnostic: `WAYLAND_DEBUG=client ./target/release/foxy-desktop 2>&1 | grep --line-buffered -E 'xdg_toplevel@[0-9]+\.set_(app_id|title|parent)'` while opening and reopening TrackList. Expect the same `foxy-desktop` app ID for the two top-level surfaces (different titles). The protocol trace checks identity, not compositor switcher behavior. Local Rust compilation and live Wayland verification are still required.

## D6.3c.2 - Linux native transient relationship

The user's D6.3c.1 retest still shows two application entries in Alt+Tab and the task manager. The filtered Wayland trace was empty; it is not evidence that the program uses X11, nor evidence that the app ID was transmitted. D6.3c.1 remains in place for shared application identity. D6.3c.2 explicitly connects the independent TrackList to the main toplevel. On Linux only, enable Slint 1.19.1's `unstable-winit-030` accessor and reuse Winit 0.30.13's `WindowExtWayland::xdg_toplevel` (introduced in Winit 0.30.10). On Wayland, issue the stable xdg-shell `set_parent` request on the borrowed child proxy, after native creation while the main window is visible; on X11 (including XWayland) set the ICCCM `WM_TRANSIENT_FOR` hint. Never use an embedded raw parent, a modal dialog, global always-on-top, or an alternate forced backend. The platform-specific requests are isolated in `desktop_window_owner.rs`, run on the GUI thread with both native window objects alive, distinct and on the same connection. No raw handles are stored, no new event queue or nested roundtrip is created. If the Winit window is not yet available, retry once via weak component handles on the GUI event loop. Failures are logged without hiding a working table. Each open (including reopen) reestablishes the native relationship. Other platforms have no new native owner code yet.

The native bridge adds direct Linux-only dependencies on already-resolved `wayland-sys = 0.31.11` and `x11-dl = 2.21.0`, using dynamic loading; the root lockfile's package dependency list needs to be refreshed locally. The independent Android package is unchanged. The restored audit tree has an older workspace lockfile, so do not distribute its stale lockfile; run `cargo test -p foxy-slint --offline` once without `--locked`, then inspect and commit the actual local Cargo.lock update. Existing application ID remains `foxy-desktop`.

Important: transient ownership is not modality. It may keep TrackList above its *own* main window and cause it to follow parent minimization/workspaces; no global window level is requested. Standard Wayland requires child surfaces to be stacked above the parent, but the shell retains control over taskbar and switcher presentation. Verify actual behavior before accepting; this native implementation has not been compiled or run in the audit environment. The two diagnostic lines indicate a request was sent, not compositor acceptance. Launch with `WAYLAND_DEBUG=1 ./target/release/foxy-desktop 2>&1 | grep --line-buffered -E 'tracklist-window|xdg_toplevel.*set_(app_id|title|parent)'`, open/reopen TrackList, then close. `[tracklist-window]` identifies the real backend even if Wayland debug output is unavailable. Also record `XDG_CURRENT_DESKTOP` and `XDG_SESSION_TYPE` if grouping remains incorrect.

References: Winit 0.30.13 `WindowExtWayland` (https://docs.rs/winit/0.30.13/winit/platform/wayland/trait.WindowExtWayland.html), Slint 1.19.1 `WinitWindowAccessor` (https://docs.rs/slint/1.19.1/slint/winit_030/trait.WinitWindowAccessor.html), stable XDG-shell (https://wayland.app/protocols/xdg-shell#xdg_toplevel:request:set_parent). Native ownership on Windows/macOS remains D6.3f work. Check Alt+Tab, task manager, parent focus, overlapping windows, closing/reopening, minimize/restore, resizing and moving across monitors before proceeding to D6.3d.

## Remaining D6.3 plan

- D6.3c: 37/37 original checks passed; D6.3c.1 identity alone did not fix grouping; D6.3c.2 native ownership fix awaiting Linux retest. Native resizable window and virtual read-only table.
- D6.3d: selection and anchor behavior, Ctrl/Shift ranges, keyboard, select all/clear, scroll to selected; shared incremental link/join counts; clipboard and editing extensions to be specified separately, not guessed from Iced. Avoid duplicate authoritative selection.
- D6.3e: shared command implementations and one Undo transaction; Split, Stitch, Break, Join, Delete (both modes), Outside grid; correct command enablement and revalidation; source metadata preserved.
- D6.3f: window lifecycle and focus, session replacement, sync protections including slot metadata, history and invalidated source indices; read-only view permitted; test Linux/Windows/macOS where available.
- D6.3g: performance and audit (30k/100k/1M points; cold table construction, warm visible-row formatting/scrolling, large selections, memory, no GUI objects/strings per source point). Verify all column/command rows against Iced. D6.4 completes two-way map/TrackList interaction, crosshair, centering and inspection. D6.7 map segment operations and editor integration remain separate.
