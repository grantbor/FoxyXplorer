# D8 — Slint interface migration

Use the owner's Iced reference as the visual and interaction guide, not as
a pixel-exact specification. Keep Slint's Fluent widgets and platform
behavior. Port existing functionality in testable steps; do not activate
live FoxySync during layout work.

## D8a.1 (revised) — top and left toolbars

Apply directly on the accepted D7d.5 baseline (not on an earlier D8a.1
proposal).

- Embed local Lucide icons with license notices. Use ordinary Fluent Buttons
  with localized hints and accessibility labels. The active map tool uses the
  theme's primary accent (Pan also lights up during temporary panning).
- Group download, kit opening, geodata import/export; grid overlays and
  color; Undo/Redo and object removal; session opening/saving/clearing;
  sidebar visibility, theme and language. Active grid/area overlays use orange
  icons when available. The grid-color native ComboBox stays present.
- Leave the eight map tools in Iced order on the compact rail. Keep zoom in,
  zoom out, reset and search below a divider. Scroll when a window is short.
  The rail is separate from the viewport, narrower than before (60 vs 92
  logical pixels). Adjust the sidebar width bound to the new rail geometry.
- Allow horizontal scrolling of the top toolbar when it does not fit.
  The scrollbars use standard Slint widgets. Retain the native button
  focus, hover, keyboard and disabled behavior; do not make a second
  state model for tool modes.
- Relocate existing Save/Clear session buttons rather than duplicating
  them. FoxyDrop and FoxyUpload remain at the bottom. Remove old
  milestone labels from the title and empty-session hint.
- All existing command callbacks and enabled predicates are retained;
  the map input geometry, renderer, lists, modals, status lines, services,
  session schema and dependencies are otherwise unchanged.

### D8a.1 (revised) — manual checks (pending)

1. Slint opens with a compact top/left toolbar, and all icons are legible.
2. Hover hints and language switching work in Russian and English.
3. Theme switching works; active map tool is accented, active layers orange,
   unavailable commands remain visually disabled.
4. Pan, temporary Space pan, S, D, T, F, W, C and R work; their active
   states follow keyboard and mouse changes.
5. Pan/zoom/reset and search still work; clicking toolbar controls does not
   act on the map beneath them.
6. GPX/labels/UTM/area label toggles and grid color work as before.
7. Import/export, map kit opening and download/simulation still work.
8. Undo/Redo and removal work with the same prerequisites and hotkeys.
9. Open/Save/Clear session in the top toolbar behave as before; Cancel
   leaves state unchanged and confirmed Clear stops FoxyDrop and disables
   FoxyUpload.
10. Hide/show and drag-resize the sidebar; the map, object lists and
    renderer still work. At minimum window size scroll top and left
    toolbars to reach every command, and enlarge again.
11. FoxyDrop, FoxyUpload and confirmations remain usable and modal
    restrictions remain in force.
12. Iced behaves as before and Slint does not start FoxySync.

Build and test on the owner's machine:
```sh
cargo check -p foxy-slint --bins --locked
cargo test -p foxy-slint --bin foxy-desktop --locked
cargo run -p foxy-slint --bin foxy-desktop --release --locked
```

Next: D8a.2 right sidebar (maps, tracks, waypoints), followed by status and
remaining interface polish. Network/sync activation and package validation
are separate milestones.

## D8a.1a — toolbar follow-up on D8a.1-revised + fix1

- Leave the eight editing tools on the left. Zoom stays available on the
  map. The top row places Wiki WPT, Wikimapia, area labels, Copernicus DEM,
  track colors and Fit after UTM. DEM network permission stays in Maps.
- Fit uses the current grid (including hidden and embedded grids), then
  active IMG or OZF2. A nodes-only grid uses the kit camera helper.
- Both desktops use the original Iced track display algorithm in
  `foxy_services::track_display`. Slint uses temporary stroke overrides for
  ordinary and selected tracks. Session loading and clearing restore the
  Properties mode. Editor data, history, file colors and source geometry
  stay independent of these overrides.
- Use the existing visible-object selection, clear selection and removal
  handlers. Keep the vertex edit scope and source protections intact.
- Move the search editor onto the toolbar. Keep keyboard navigation and a
  result overlay clamped to the viewport. The Fluent editor provides its
  own clear icon. A separate control collapses the results.
- Keep the session group on the right, followed by theme, disabled
  FoxySync, FoxyDrop, Settings and About. FoxyUpload remains in the footer.
  The Settings dialog stages language, sidebar visibility and grid color
  until Apply. The profile defaults to automatic grid color for missing or
  invalid values. As with other preferences it is saved on normal exit.
- The About dialog reports the Slint package version. FoxySync remains
  deferred until the earlier agreed desktop-package milestone.

Manual checks still pending: test the full row at 1200 px and with scrolling
at 860 px, search navigation and focus, layer toggles with and without
network permission, all three color modes across selection and Undo/Redo,
grid and map fitting, Settings cancel/apply and persistence, session actions,
FoxyDrop status and the unchanged FTP flow.
