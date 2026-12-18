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
  FoxySync, FoxyDrop, Settings and About. D8a.7 moves FoxyUpload into Settings.
  The Settings dialog stages language, sidebar visibility and grid color
  until Apply. The profile defaults to automatic grid color for missing or
  invalid values. As with other preferences it is saved on normal exit.
- About reports the application version from `foxy/Cargo.toml`. FoxySync remains
  deferred until the earlier agreed desktop-package milestone.

Manual checks still pending: test the full row at 1200 px and with scrolling
at 860 px, search navigation and focus, layer toggles with and without
network permission, all three color modes across selection and Undo/Redo,
grid and map fitting, Settings cancel/apply and persistence, session actions,
FoxyDrop status and the unchanged FTP flow.

## D8a.1a-fix1 — toolbar acceptance

The owner confirmed all five Wiki-WPT checks and the commands on the top
and left toolbars. Wiki files may occur in the Data subdirectories of
kit folders 5, 6 and 7, with duplicate copies. Keep a single reference
layer. Toolbar layout polish is deferred.

## D8a.2 — right sidebar

Use the Iced screenshot and foxy/src/ui/panel.rs as the layout reference.
The three sections share the background, with thin dividers. Maps has a
scrolling list of Garmin IMG when present, Ozi layers, then the four XYZ
sources in Iced menu order. See D8a.3 for automatic online loading and
D8a.7 for the current map and simplification settings. The panel defaults to
400 logical pixels for a fresh profile. Existing widths are preserved.

Tracks and waypoints have separate search, visibility, virtualized rows and
bottom commands. The format row uses the current selection. See D8a.5
for the direct native file chooser. Common formats retain mixed selections.
The trash action only removes the corresponding section's selection after
confirmation. The global toolbar still uses the original commands. No
new network service, session field, dependency or Iced behavior change.

### Manual checks

1. Compare both themes with the reference at a wide window and with the
   sidebar resized. Scroll maps, tracks and points independently. Check
   both languages, hide/show, restart and short windows.
2. Open a kit, switch Ozi layers and all four XYZ sources. Verify the
   active row, names and map count. Open IMG from Settings and fit it.
   Check Cancel and Apply for IMG and simplification tolerance.
3. Check track/area markers, point counts and distances after editing,
   Undo/Redo and display color changes. Check waypoint coordinates,
   local dates and times, missing timestamps and description tips.
4. Check name filters, visibility, Alt+eye, Ctrl/Shift selection, double
   click, context actions, drag reorder and reveal from map/search.
5. Exercise properties, simplify, cleanup, TrackList, merge, split,
   fitting several selected tracks, centering a waypoint, projection
   and measurement. Check disabled states for incompatible selections.
6. Open each save strip, choose a format and check the proposed file name.
   Include mixed selections, filtered rows, WPT+ and Cancel.
7. With mixed selection, cancel and confirm each section's removal and
   check the other section is untouched. Check source files and Undo.
8. With FoxyUpload off, neither cloud icon should appear. Enable it and
   check PLT, WPT and WPT+ preparation. No implicit FTP transfer.

## D8a.3 — automatic online maps and track properties

This supersedes the earlier XYZ and DEM permission checks. The active XYZ
source loads visible tiles automatically with the shared provider's cache,
zoom, pacing and backoff rules. Ozi and IMG suspend XYZ work. DEM uses the
shared cache and stationary-view delay when enabled. FTP is unchanged.

The track dialog follows the Iced layout. It uses the existing draft and
save handlers. The nine basic swatches use the Iced palette file if it
contains nine RGB triples. The expanded rows use the shared 60 colors.
Only the fields scroll on short screens. Drag the title to see the map.

### Manual checks

1. Start on XYZ, move outside cached coverage and switch among all four
   sources. Switch to a local map and back. Restart with XYZ selected.
   Check DEM independently with the layer off and on.
2. Open a track in both themes. Check date shortcuts, callsign, numbers,
   suffix, source tooltip and the colored template. Try Zadacha and Veter.
3. Choose Polygon, expand each palette, pick different line and fill
   colors on an ordinary track and check the preview. Switch back to Line.
   Check HEX input, small windows and Escape with a palette open.
4. Cancel a preview, apply and undo another, cancel an overwrite prompt,
   then save a new file. Check protected tracks remain read-only.

## D8a.3a — track properties in a Slint window

D8a.3 passed all 14 manual checks. Use Iced as the guide to actions and
field grouping. Let Slint and the window manager provide desktop chrome,
moving, sizing and closing. The track form now has its own Window on the
existing event loop. There is no custom title strip or client-side drag
handler. The user controls the size even when a palette opens.

The main view and TrackList keep their existing editing guards during
preview. Return to track properties explicitly re-presents the same Slint
component, including any pending overwrite question. Window placement,
stacking and desktop grouping are left to the platform. This editor uses
only Slint window operations and does not call the Linux-specific TrackList
ownership adapter. The file chooser gets the editor window as its parent.

### Manual checks

1. Open from the list, double-click and context menu. Compare system
   decorations with TrackList. Move and resize, including on another display.
2. Minimize the editor and return from the main window. Check that the
   current draft, palette and preview survive. Check both locales and themes.
3. Confirm that background map, history and TrackList edits stay blocked.
   Close with the system button or Alt+F4 and verify cancellation. Reopen
   another track. Escape closes an open palette before cancelling.
4. Switch between Line and Polygon. Try both palettes at minimum height.
   Apply and verify Undo/Redo. Check a protected track remains read-only.
5. Cancel the file chooser and decline overwriting an existing file after
   adding an extension. Verify the draft survives. Try a write failure,
   then save successfully. Closing during an active write must not discard
   the draft. Confirm the editor closes after success.

## D8a.3b and D8a.4 — native property windows

The owner confirmed the three D8a.3b stacking checks, including restore
and the native save dialog. Both property editors use Slint Window with
always-on-top and the existing Linux owner relationship on each show.
The user controls window size. The fields scroll while actions stay visible.

Waypoint properties use the same window for new and existing local points
and for inspection of protected points. The category catalog supplies the
basic background colors, with black added. The shared extended palette and
HEX input are available through the chevron. The two text colors and label
preview remain independent of the selected background. Magnetic declination
is frozen when the editor opens. Projection and measurement stay separate.

### Manual checks

1. Open a waypoint via the list, double-click and map menu. Check source
   name, path tooltip, both languages, both themes and protected objects.
2. Open a new point from the map tool and context menu. Cancel, then apply
   another point. Check the preview disappears on cancel and Undo/Redo
   affects only the committed change.
3. Try decimal and sexagesimal coordinates, a grid node, and a node with
   azimuth and distance. Verify elevation after a coordinate change, invalid
   inputs, empty optional values and azimuth limits 0, 359 and 360.
4. Test category color, manual override, both text colors, expanded palette,
   HEX, unknown imported codes, narrow windows and the map preview.
5. Check stacking, minimize and return with partially typed input. Check
   main and TrackList commands remain blocked. Escape first collapses the
   palette. The system close button and Alt+F4 discard the draft.
6. Reopen another point and a track. Check both track palettes, projection
   and measurement.

## D8a.5 — direct local saves

The toolbar export button and temporary export selection window are gone.
Save in either sidebar shows the format row. Choosing a format opens the
native file chooser with a snapshot of the selection in session order.
The initial directory is the existing 10-Tracks folder, the kit folder,
or the last save directory when no kit is open.

### Manual checks

1. Save a single PLT with and without a description. Check the proposed
   base name is the description or, when blank, the track name.
2. Select several tracks and points. Save a GPX and reimport it. Check
   the first selected track supplies the name and all selected objects
   are included. Check the format restrictions for PLT, FIT and WPT.
3. Save points as WPT. Check Waypoints_YYYYMMDD.wpt uses the local date.
   Cancel and verify no file, object, selection or history changes.
4. Choose WPT+ and open a disposable WPT. Opening immediately merges
   selected points. Check updated records with matching names and
   coordinates, unchanged records, unrelated points and a malformed file.
5. Check overwrite protection when adding a missing extension and when
   selecting a FoxySync source. Check keyboard shortcuts after saving.
   Cloud commands still use their own preparation and transfer flow.

## D8a.6 — sidebar alignment and map defaults

The track and waypoint lists use the same centered glyph buttons as their
headers. Both filter fields match the adjacent 30 px buttons. Map and list
context menus share a heading and 30 px command rows with 13 px labels.

A loaded regional IMG appears first. Since D8a.13, opening a kit selects
its first usable raster. Session restoration respects the saved raster
and camera. IMG remains the default without a selected kit layer, with
the configured XYZ provider as fallback. Finishing an IMG load in the
background leaves the current selection intact.

### Manual checks

1. Check both eye states, Alt+click, group visibility, filtering and
   alignment in both lists with the sidebar narrow and wide.
2. Compare the map, track, area and waypoint menus in light and dark
   themes. Check disabled actions, long labels, hover and keyboard use.
3. Open an IMG, change maps and restart. Open a kit with Ozi layers,
   a kit without them and a saved session. Check the first row and
   active source, then switch to each raster and online provider.
4. Check a missing IMG falls back to a kit raster or the online provider.
   With no IMG configured, check the list starts at the first available
   layer and the map count is correct.

## D8a.7 — Settings

The toolbar opens a separate Settings window with three native Slint tabs.
The desktop adapter validates drafts before applying them. The normal
desktop profile retains preferences on clean shutdown. The existing session
and map controllers keep ownership of the camera, FoxyDrop folder and IMG.
Iced configuration and production credentials remain unchanged.

- General uses the shared coordinate parser and the Slint light/dark modes.
  The start location applies when the session has no camera and after
  clearing a session. An existing view is preserved.
- Maps accepts an IMG path or a blank value to disable it. The grid retains
  the chosen RGB value in automatic mode. A configured personal Wikimapia
  key in the Slint keyring takes precedence over the read-only Iced fallback.
  The application key option requires a key compiled into the binary.
- Data exchange reads the existing Slint FTP profile on first access.
  A blank password can only retain credentials for an unchanged connection.
  Profile editing is independent of permission to upload. Ordinary FTP is
  unencrypted. The downloader retains its own FTP check and profile editor.
  An active FoxyDrop server keeps its receive directory until stopped.

### Manual checks

1. Open Settings without a kit. Check stacking, keyboard navigation,
   scrolling, both languages, both themes and reopening after Cancel and X.
2. Edit all three tabs, switch between them, cancel and reopen. Check that
   nothing changed. Repeat with Apply. Check an invalid location, decimal
   and sexagesimal input, restart, a saved camera and a cleared session.
3. Choose and remove an IMG. Check the first row and fallback map. Test
   automatic and manual grid color, extra swatches, HEX and restart.
4. Test personal and application Wikimapia keys when available. Leave the
   secret blank and check an existing key still works.
5. Check FoxyDrop folder selection when stopped and locked while active.
   Check the folder survives saving and reopening a session.
6. Verify the old footer button is gone. Check a blank password with
   unchanged and changed connection fields, invalid port, inaccessible
   keyring, Cloud actions, FTP checks in kit download and session clearing.
   Applying settings must not start a transfer.

## D8a.8 — About, data sources and licenses

The About and license windows use the native window frame and the same
owner as Settings. The license text is a scrollable, selectable, read-only
block. Both windows use the Russian and English strings compiled from
`foxy-slint/assets/translation.json`. Changes to the data sources or bundled
icons should also be reflected in the notices there.

Only the check button starts a request. Both clients use the shared
`foxy_services::update_check` service. Slint compares the latest stable
GitHub release tag with the version in `foxy/Cargo.toml`, the manifest
used by the release workflow. The release link opens a browser. The
application never downloads an installer or runs an update.

Manual checks

1. Open About in both themes and languages, with and without a kit.
   Verify the version against the manifest and the main window footer.
2. Check that GitHub opens the repository and Manual opens
   `docs/user-guide.md` on the main branch.
3. Check updates, including a failed request while offline, then retry.
   A newer release should display its tag and a link to the release page.
   Equal or older versions should have no release link.
4. Scroll and select text in the license reader. Back, Escape and the
   system close action should all restore About and its check result.
5. Close About during an outstanding request. The main window should
   become usable immediately and a late result should not reopen About.

## D8a.9 — desktop status bar

- The cursor line uses the context menu's logical-pixel projection, the
  active GPX grid (including session overlays), and the same WGS84 nearest
  node calculation as Iced. The magnetic model uses the map centre and
  local date. An unavailable model leaves a dash for the magnetic bearing.
- The second line shows WMM2025 declination, Mercator metres per logical
  pixel, active layer, object totals and version. Below 1160 logical
  pixels the object totals move to a separate line. Map size stays fixed
  as counts, cursor coordinates and temporary messages change.
- The selected and total lengths use the segment-aware cached distances
  of all current tracks, including hidden ones. Stale IDs, sidebar filters
  and selected track vertices do not contribute additional objects.
- Action results occupy the cursor line for five seconds. Autosave failures
  have priority. Hover over the version for camera and rendering diagnostics.
  Attribution stays on the map independently of temporary messages.

Manual checks

1. Compare pointer coordinates, distance and magnetic bearing with Iced.
   Change zoom under the pointer and switch between kits, an embedded
   session grid and no grid. Toggle grid visibility.
2. Check elevation with DEM enabled, including locations with no data.
   Check the source credits with Wikimapia and the DEM legend visible.
3. Switch OZF, IMG and all online sources. Verify actual tile zoom, cache
   and queue values. Resize the window and switch language and theme.
4. Select tracks and waypoints on the map and in the lists. Hide, filter,
   delete, edit, undo and redo. Compare totals with multi-segment tracks.
5. Check temporary feedback, session clearing and autosave failures. Verify
   that no overlay or notice shifts the map while navigating.

## D8a.10 — floating lists in compact view

Tab on the map toggles the Iced-style compact view. The window stays at
its current size. The map retains its left tools and status bar. The
previous sidebar visibility and preferred width remain in the profile.
Starting track inspection returns to the ordinary docked layout.

The floating panel shares both ObjectList instances with the dock. Its
two headers start collapsed. Clicking either title toggles that section,
closing the other. The title and chevron form the drag handle, with a
three-pixel movement threshold. Search and visibility controls are
independent. The panel retains its position until the application exits.
The height limit includes both headers and is 75% of the window height.
The unfiltered count determines the height so filtering does not move the
header. The list scrolls within the remaining space.

Manual checks

1. Toggle Tab from the map, including with a hidden sidebar. Confirm the
   original dock width and visibility on return. Re-enter with both lists
   collapsed and the last position retained.
2. Drag either header to all four edges. Verify a drag never toggles a
   section and a click opens, switches or collapses a single list.
3. Exercise search, clear, visibility, selection, row dragging and the two
   right-click menus. Verify that clicks and scrolls inside the floating
   panel do not move, edit or zoom the map beneath it.
4. Check zero, three and many items, resize while expanded, and open a
   long list at the bottom edge. Keep both headers and the footer visible.
5. Press Tab from the floating search editor. Verify that the filters,
   visibility, selection and context actions agree with the dock.

## D8a.11 — Toolbar, search and Linux desktop identity

The toolbar uses the same 8 px spacer before Delete and between groups.
The search overlay follows the text editor across both workspace columns.
Its width excludes the collapse button.

On Linux the seven desktop windows share the Iced app ID `foxyxplorer`
and use the original PNG. The Slint executable and profile keep their
existing names. An installed FoxyXplorer package already provides the
desktop entry and icon. For an unpackaged build, run once from the
repository root as the current user after building the release binary.

```sh
python3 foxy-slint/tools/install-desktop.py
```

For a debug build or a custom target directory, pass the path to the
executable as the only argument. The script installs a user launcher
and icon under XDG_DATA_HOME (default `~/.local/share`). It leaves an
existing system launcher in place and refuses to replace conflicting
user files. The launcher points to the chosen executable by absolute
path. Running the application does not install anything.

Manual checks

1. Confirm the groups of three and nine on the left. On the right
   check Open and Save, Clear, FoxySync and FoxyDrop, then Theme,
   Settings and About. Compare all gaps with the one before Delete.
2. Open global search, widen the sidebar, resize the window and scroll
   the toolbar. Both edges of the results should track the editor.
   Exercise keyboard navigation, activation and the collapse button.
3. Restart under Wayland and check the taskbar, switcher and window
   decorations that support icons. Open TrackList and a properties
   window and check that all report the same app ID.

## D8a.13 — Kit selection and vertical list scrollbars

All list views reserve a 16 px lane at the right edge, including the
floating lists and search results. The lane stays empty when all rows fit.
The scrollbar shares the view's vertical offset and uses the visible
height to account for horizontal scrolling in TrackList.

Manual checks

1. Start with a regional IMG, scroll the map list down and open a kit.
   Check the first usable kit map is visible and selected. Repeat with
   a downloaded or simulated kit, and while IMG is still opening.
2. Select another raster and reopen the saved session. Check the layer
   and camera. Try a grid-only kit with and without a regional IMG.
3. Check long track and waypoint lists in the sidebar and floating panel.
   Filter down to a single result and clear the filter. Confirm the last
   column stays aligned and the scrollbar remains outside the data.
4. In both themes check the idle thumb, hover, drag, wheel and page clicks
   in these lists, maps, search results and TrackList. Check the first and
   last rows, keyboard navigation, selection and horizontal scrolling.

## D8a.14 — Track folders

Use the menu, calendar-range and circle-gauge buttons after the track
search field in the dock or the expanded floating panel. The toolbar's
color control is independent of the list mode. A new workspace starts
flat. Within a group the original session order remains intact.

* Date uses the same day as chronological colors. It checks the description
  and name for a dated template or YYYYMMDD prefix, then the date property,
  then the first valid recorded timestamp in UTC. Days sort oldest first.
  Undated entries follow the dated groups.
* Transport recognizes Lisa, Avtonom and Kinolog on foot, Veter by car,
  BPLA and Bort by air, and Pegas on horseback. Latin and Russian spellings
  are case insensitive. An unrecognized template, an area or an unnamed
  route with only the default Lisa1 placeholder goes into Other.
* Click the chevron or title to fold a group. The eye controls all members,
  including filtered rows. Orange indicates partial visibility. Clicking
  it shows the entire folder. A search opens matching groups temporarily.
  Clearing the filter restores the previous folds.
* Shift follows displayed rows. Switching views keeps selection. A direct
  hit on the map or global search can expand a folder to reveal a track.
  Manual reordering requires the unfiltered flat view.

### Reuse in another frontend

Keep one `foxy_services::track_groups::View` per workspace. Set `mode`,
call `restart_search` on query edits and request `rows` with the current
tracks and query. Each header carries a typed folder key and aggregate
visibility. Each track row points back to the original slice. Resolve
stable object IDs before dispatch and rebuild rows after source changes.
Use `toggle_fold`, `reveal` and `toggle_visibility` with live membership.
Only visibility changes require a map refresh and session dirty flag.
For range selection pass displayed IDs to
`foxy_core::selection::extend_sidebar_range`. No Slint or DEM feature
is required for grouping.

### Manual checks

1. Open a mixed session and switch between modes, including with a filter
   and with both types of floating list. Check folder order and totals.
2. Fold groups independently and clear a name search. Verify selection,
   individual eyes and group eyes across modes, including a partial group.
3. Exercise Shift across groups, Ctrl, map and global search reveal,
   double-click, context menus and flat drag ordering.
4. Cycle Properties, Rainbow and Chronology while grouped. Verify marker
   colors after reopening a folder. Rename a track, undo and redo.
5. Save and reopen. Confirm the original track order and visibility,
   with no folder rows in the session or exports.

## D8a.15 — Waypoint folders

The waypoint list has its own menu, calendar-range and list-todo buttons.
The default is the flat session order. A folder preserves the order of its
members. Grouping and folds are independent of the track list.

Category folders use the same codes, titles and ordering as the properties
editor in `foxy-core/assets/waypoints.csv`. Only populated folders appear.
Unrecognized codes retain separate folders labelled with their original
codes. Missing codes appear under No category. Color does not determine
membership.

Day folders use exactly the local time displayed in the row, oldest first.
A recorded offset takes precedence over the stored time zone and the
recording location. The fallback is UTC. Points without a usable time
appear under Undated. Recording times in the session remain untouched.

For mobile clients, keep one `foxy_services::waypoint_groups::View` beside
the track view. Both use the same folding, filtering and visibility
mechanics. The point row includes its original index and local timestamp.
Enable the shared geodata feature for offline time-zone lookup. Without
it, the explicit offset and UTC fallback remain available.

Manual checks

1. Switch both lists independently, also in the floating panel. Confirm
   that changing the track colors has no effect on the folders.
2. Compare categories with the editor. Try two points of the same color
   with different codes, an uncategorized point and an unknown code.
   Change a category and exercise Undo and Redo.
3. Check recorded offsets across midnight and a point without time.
4. Fold a folder, filter by name, toggle the folder eye and clear the
   filter. Check the original fold state and all members on the map.
5. Check Ctrl and Shift, measurement direction, context actions, map
   hits, global search and WPT export. Flat mode restores manual ordering.
