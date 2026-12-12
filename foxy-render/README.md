# foxy-render (D6.0f)

GUI-independent rendering support, shared by desktop and Android. The first
extracted production API is `Raster`, the bounded geometry raster layout.

- `foxy-core` retains domain data, commands, coordinate transforms and the
  existing camera mathematics. The renderer is a consumer, never the owner of
  editable session state.
- `foxy-render` will hold display-only geometry/LOD, rasterization, caches and
  rendering jobs. It must not depend on Slint, Iced or platform window APIs.
- `foxy-services` provides data access and decoding; GUI adapters coordinate
  those services and the renderer. No reverse dependency from core or services
  on the renderer is needed.
- The GUI adapters retain image creation, input, window state and presentation.
- Preserve f64 geometry and stable object/segment/vertex identities. Do not
  use simplified display geometry as the source for edits or hit testing.
- Logical pixels, physical raster pixels and world coordinates are distinct.
  The existing 4096-pixel side and 8,388,608-pixel area limits are unchanged
  (32 MiB for one tightly packed RGBA8 raster). The effective scales may
  differ from the requested DPI after downscaling or rounding.

D6.0a moves only the shared layout and marker scale calculation. The camera,
LOD, existing pixel storage, caching, tile workers and GUI image conversion
remain unchanged. Future extraction should follow actual call sites rather
than inventing a parallel renderer or a speculative full scene API.

The Android app remains a separate workspace and consumes this package by
path. When adding the package, refresh the desktop and Android lockfiles in
their respective workspaces before running `--locked` checks.

D6.0b reuses `foxy_core::map::xyz::Projection` for logical-pixel geometry
and label placement. `Raster::logical_to_pixel` applies the actual raster
scale separately. The desktop continuous camera supports the legacy Iced
minimum projected scale (0.05 m/logical px), but XYZ providers retain their
existing tile-level limits. Android gestures and the prototype benchmark
retain their earlier ranges. World-center clamping and Iced input policy
remain unchanged.

D6.0c extracts the existing Slint desktop/Android display geometry preparation:
normalized Mercator runs, bounds, chunked track LOD, line and polygon clipping,
and conservative open-path edge blocks. Existing scene assembly selects when
LOD is allowed; polygons, dashed tracks and the selection overlay retain their
previous rules. The 0.75-pixel tolerance, 255-edge simplification chunks and
128-edge culling blocks are unchanged. The shared module never edits session
objects or returns a mapping for vertex editing. Iced rendering, raster
storage, GUI image conversion and scheduling are not changed in this step.

D6.0d moves the existing scene assembly and CPU rasterizer (including marker
sprites) into `scene`, and the transparent geometry tile cache into `tiles`.
The already-used geoio and tiny-skia dependencies are now also direct
renderer dependencies; refresh both workspace lockfiles without changing
versions. The cache keeps existing band, DPI, crop, empty-entry and eviction
rules. `RawPixels` owns premultiplied RGBA8 bytes shared by snapshots; a full
tile takes ownership of the raster Vec. The synchronous adapter writes
straight to native Slint storage through `TilePixels`. Background images
are copied once per new buffer identity at the GUI boundary; raw bytes and
GUI images can coexist, so the existing raw cache byte target is not a
process-memory budget. A separate 32 MiB soft target drops offscreen
converted GUI images when exceeded, never the currently shown tiles. In D6.0d
the worker lifecycle was still in the adapter. XYZ/IMG basemap caches, Iced
and the S1 experiment are unchanged.

D6.0e moves the existing worker lifecycle and publication policy into
`background`. The worker owns an immutable shared geometry input, maintains
one outstanding job (including an unconsumed result), and tags completions
with an epoch. Reset clears the accepted snapshot and invalidates outstanding
work without waiting for or interrupting an executing raster operation. Only
the latest requested view is submitted after the previous completion drains.
Coverage, DPI and preview preference rules are unchanged. The GUI receives
shared raw pixels and completion statistics, converts them once per buffer
identity and retains the existing GUI image budget. Session/layer ownership,
retiring displayed models, UI scheduling and synchronous fallback remain
with the adapters. This change adds no dependencies.

D6.0f extracts the selected-track layer lifecycle into `layers`, retaining its
64 MiB raw tile target, one draining job and synchronous fallback. Invalidation
returns a signal to retire the native model immediately. Native image caching
and the direct synchronous draw remain in the Slint adapter. Waypoint label
anchors and broad-phase culling use the same common module; text measurement,
styles and native strings stay in the GUI. `VertexRef` / `vertex_position`
resolve a single source vertex against the caller's current track version
without LOD or a full-track traversal. The caller must invalidate indices
across structural edits. No vertex editing UI or TrackList is introduced here;
those are D6 tasks. The Iced renderer and Android input/UI are unchanged.

D6.0f.2 replaces the selection layer's whole-scene reset with independent
track snapshots, ordered by the original polygon/open-line drawing passes.
One worker prepares the projected geometry and renders missing snapshots;
completion revisions are per object. Removed and hidden objects are no
longer published, while a still-selected object's accepted snapshot can
remain until its replacement arrives. Style-only edits reuse prepared
vertices. The bounded warm cache enables fast repeated Ctrl+A/Ctrl+D at the
same camera; first-time selection still requires asynchronous work. Exact
source geometry (no selection LOD) is used with conservative edge blocks.
The 64 MiB soft raw target and 32 MiB native image target are not total RAM
limits. Inactive groups and prepared vertices are bounded; pathological
visible overlap falls back to a combined raster to avoid unbounded image
counts. In that exceptional mode, removing a member must retire the combined
image, since it cannot be separated into individual objects. Source data,
session formats, Android UI and the Iced renderer are unchanged.

D6.0f.3 distinguishes first presentation from an already displayed selection.
A reactivated entry may keep its cached source geometry and images, but its
first visible rows must match the current raster zoom band and DPI (exact
zoom for the full-raster fallback). Late completions cannot expose an
old-scale stroke as the first selection image. Immediate GUI selection sync
can remove old rows before the camera tick, but only that tick confirms the
new selection presentation. Already displayed selections retain the existing
motion preview while the replacement renders.
