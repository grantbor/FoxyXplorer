# FoxyXplorer — эксперимент Slint, S1

Изолированное настольное приложение. Не изменяет исходники `foxy`, не читает
его настройки и не загружает карты или сессии. Сцена синтетическая, а не
географическая карта. Android и iOS на этом этапе не собираем.

## Сборка

Требуется Rust 1.95 или новее (MSRV Slint 1.19.1). Уже имеющийся Cargo подходит
при соответствующей версии компилятора. Slint и tiny-skia загружаются Cargo;
отдельная установка Qt, Slint SDK или Android SDK не нужна. На Linux нужны
обычные системные библиотеки Winit/X11/Wayland, шрифты и OpenGL для FemtoVG.
См. [требования Winit](https://docs.slint.dev/latest/docs/slint/guide/backends-and-renderers/backend_winit/).

Из каталога `foxy-slint`:

```sh
rustc --version
cargo test --locked
cargo run --release --locked -- --perf
```

Начиная с D5.0w используется общий `Cargo.lock` в корне репозитория.
Обновление lock-файла выполняется из корня; после этого используйте `--locked`.

Для сравнения двух рендереров отдельно (Linux/macOS):

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked -- --perf
env SLINT_BACKEND=winit-software cargo run --release --locked -- --perf
```

Это запрос выбора рендерера, а не измерение фактически выбранного GPU/API.
FemtoVG требует OpenGL. Если запуск не удался, сохраните вывод терминала.

## Проверка

- Запускается окно, отображаются кириллица, сетка, кривая, полупрозрачная
  область и четыре маркера. Поле ввода проверяет клавиатуру и буфер обмена.
- ЛКМ перемещает сцену, колесо масштабирует вокруг курсора, +/- масштабируют
  вокруг центра, «Сброс» возвращает исходное состояние.
- При изменении размера окна буфер следует за областью сцены; при HiDPI
  логические координаты не смешиваются с физическими пикселями.
- При сворачивании и восстановлении окно должно продолжать работать.
- Счётчик кадров при неподвижной сцене не увеличивается. В S1 таймер проверяет
  состояние каждые 16 мс; постоянной перерисовки нет. Это простой способ
  объединения событий, а не окончательная модель энергопотребления.
- С `--perf` консоль печатает первый кадр и далее каждый 30-й подготовленный
  кадр. `cpu_ms` включает выделение/заполнение буфера и передачу Image в UI;
  не включает GPU-загрузку, композицию или вывод на экран. Это не FPS.
- Максимум на один RGBA-буфер — 32 МиБ и 4096 пикселей по стороне. Если окно
  больше, сцена масштабируется при показе; общий расход памяти может быть
  выше из-за предыдущего изображения и внутренних ресурсов рендерера.

## Дальше

S2 — настоящие тайлы и картографические проекции, S3 — треки, точки, области и
сетки, S4 — сборки Linux/Windows/macOS, S5 — Android APK. Не переносим
продукционный интерфейс и не меняем основные библиотеки до проверки подхода.

## S2.1 — native Slint images and real cached tiles

The second binary `slint-map` is independent of the S1 synthetic scene. It
reads already downloaded 256×256 XYZ images from the existing FoxyXplorer
cache, with the same directory layout and source-specific attribution:
`<cache>/foxy/{osm,otm,s2,esri}/{z}/{x}/{y}.{png,jpg}`. With `--cache`, pass
**the `foxy` directory itself**, i.e. the parent of the provider directories.
This experiment never writes to the production cache or makes HTTP requests.
Existing cache expiry is intentionally ignored in the offline experiment.

```sh
# In foxy-slint: the first command updates Cargo.lock for the new dependencies.
cargo test
cargo test --locked

env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 54.888521 83.065862 --zoom 13 --perf

env SLINT_BACKEND=winit-software cargo run --release --locked --bin slint-map -- \
  --source osm --center 54.888521 83.065862 --zoom 13 --perf
```

If tiles are absent (gray rectangles), open the same region and provider in
ordinary FoxyXplorer first, or select a region/level already cached. Use
`--source otm`, `--source s2` or `--source esri` for the other three providers.
The default cache root is the same system cache path as in FoxyXplorer, and
`--cache PATH` overrides it. Missing tiles are cached as negative entries;
restart the experiment after downloading more tiles in the ordinary app.
S2.1 has no parent-tile fallback, online downloading or provider switching
within the window; these are intentionally outside this first experiment.
The world is shown once, without antimeridian wrapping, as in the desktop app.

Each loaded tile is a separate Slint `Image` positioned in logical pixels.
Shared tile edges are rounded consistently in physical pixels, at the
current DPI. There is no full-window RGBA rasterization in S2.1. A single
worker reads/decodes at most eight outstanding requests; old queued jobs
are bounded but not cancelled. A read-only LRU cache holds at most 256
positive/negative entries, i.e. up to 64 MiB retained RGBA pixels. At most
192 tile placements are requested for one view (extremely large views can
select a coarser tile level). These are not limits on total RSS or VRAM:
Slint/renderers can retain their own additional resources.

### Repeatable performance test

With the same source, centre, zoom, window size and DPI for both backends:

1. Wait until the initial tile count settles. Prefer a completely cached view.
2. Press «Сброс», then «Автотест». This performs 240 deterministic camera
   updates (pan and fractional zoom at the same integer tile level, except
   when starting near a level boundary) on a 16 ms timer. Mouse interaction
   is disabled during the replay; resizing cancels it.
3. Press «Автотест» a second time for a warm-cache measurement. Send the
   `[perf] slint-s2 replay` lines from both runs. For direct comparison,
   prefer runs with `incomplete_updates=0` and `disk_reads=0`.
4. Check for visible seams, flicker, artifacts on fractional zoom, and
   responsiveness in normal and maximized windows.

`cpu_ms` and `cpu_mean/p95/max_ms` measure UI-side tile preparation (including
conversion of newly read pixels into Slint Image, visibility, model updates).
`worker_ms` is cumulative file read/decode time on the background worker.
`updates_per_s` counts timer-driven camera updates; it is **not displayed FPS**.
Texture transfer, composition and presentation may occur later. We will need
separate renderer/frame measurements for the Iced/Slint comparison in S3.

The original S1 `cargo run --release --locked -- --perf` still launches the
synthetic scene. No production crate is modified by this experiment.

## S3.1 — first geodata overlay measurement

The same `slint-map` binary accepts repeated `--data FILE_OR_DIR` and
`--grid GPX` options. A data directory is scanned non-recursively, in sorted
order, for GPX/PLT/WPT/KML/KLM/FIT/TRK/MS files. Prefer a dedicated directory
with only the tracks and waypoints exported from the chosen real session;
do not include both original and exported copies. A separate grid GPX is
rendered with muted line and marker styles, not included in the track count.
No `.foxy` session reader, labels, selection, editing, exact grid-line/node
alignment, UTM grid generation, production style reproduction or online tile
fetching yet. PLT polygons (flags 10/20) are drawn with a translucent fill if
one is requested, rather than Ozi hatch styles. A circle exported as a polygon
is drawn as that polygon. The original source files and tile cache stay
untouched. No GPS recorder or other production functionality is added.

```sh
# In foxy-slint (the existing local geoio crate is a new path dependency)
cargo test
cargo test --locked
# Substitute an actual directory and, if desired, an actual grid GPX path.
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 54.888521 83.065862 --zoom 13 --perf \
  --data /path/to/exported-geodata
# The same command with SLINT_BACKEND=winit-software for the software renderer.
# Optional: append --grid /path/to/grid.gpx (not also in the data directory).
```

S3.1 retains independent native Slint tile images from S2.1. It projects
geodata to f64 Web Mercator at startup and retains separate source segments.
It skips unprojectable vertices and breaks tracks at the antimeridian (no
wrapping). One transparent premultiplied RGBA overlay is rebuilt with Tiny-skia
on camera changes, bounded to 4096 pixels per side and 8,388,608 pixels total.
Whole offscreen parts are culled, but all vertices of intersecting parts are
processed. This is intentionally a simple **unoptimized reference**; there is
no simplification, spatial indexing, tile-level geometry cache or GPU geometry
renderer yet. Limits: 256 MiB encoded per input file, 5 million retained
vertices/markers total. Slint and the renderer can retain additional memory.

For **each backend**, keep the window size, initial center, zoom, source and
input data identical. Click Reset, hide geodata and run Autotest twice to warm
up the tiles. Then show geodata and run Autotest twice, without moving the
camera manually between runs. The same 240 camera updates are used in each
case. Compare the second run of each pair. The initial `[slint-s3] files=...`
line reports the dataset size. The two `[perf] slint-s2 replay` / `[perf]
slint-s3 replay` lines report the tile baseline and geometry workload:

- `overlay_mean/p95/max_ms`: CPU time to allocate, draw and hand off the
  transparent buffer, excluding actual texture upload and presentation.
- `total_mean/p95/max_ms`: combined tile and overlay preparation.
- `max_parts`, `max_vertices`, `max_markers`: maximum submitted per update;
  vertices include offscreen vertices belonging to an intersecting part.
- `rasterized_updates`: should be 240 when geometry is on, 0 when off.
- `updates_per_s`: timer/update throughput, NOT actual displayed FPS.
- `buffer`, `limited`: physical raster resolution and whether it was capped.

Choose a view with real tracks/points visible; otherwise the measurement
only exercises a nearly empty overlay. Report the two replay lines for both
states on both backends. The old S1 binary and the S2.1 run with no data
arguments remain available for comparison. Production source files unchanged.


## S3.2 — split timings and deterministic stress workload

No rendering algorithm or dependency changes. The additional
`[perf] slint-s3 phases` line splits the overlay preparation time into
allocation (including initialization), explicit clear, geometry drawing
(including projection to pixels, culling, path construction and rasterization),
and publishing the `Image` property to Slint. Each phase reports mean, P95
and maximum. `publish` is not GPU texture transfer or presentation timing.
Measurements include small timer overhead; the sum of phase means need not
exactly equal `overlay_mean_ms`.

A standalone `--stress N` mode generates N track vertices (1000 per track,
1000..1000000, multiple of 1000), 12 polygons, 200 waypoints, 14 grid lines
and 48 grid nodes. No RNG or external data is used. It is a synthetic workload,
not a replacement for real-session benchmarks. Do not mix with `--data` or
`--grid`. It is centered on the initial camera, with geometry sized in
logical pixels at the initial zoom (clamped inside the Mercator world).

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 54.888521 83.065862 --zoom 13 --perf --stress 100000
# Repeat with winit-software and the exact same camera and viewport/DPI.
```

Start with 10000 and 100000 track vertices; only try 500000 if those tests
remain usable. Use the same window size and DPI (compare `logical`, `buffer`
and `dpi`), click Reset before replays, and take the second replay after
the cache is warm. The synthetic fixture is deliberately not optimized.
If the replay is too slow, close the experiment rather than running the
larger fixture. Also repeat a real session with the actual grid GPX and
waypoint/polygon files if available. Compare `max_vertices` and `max_markers`
as well as the timings; offscreen parts are culled.


## S3.3 — grid classification and marker sprite A/B test

A real search grid exported as GPX/WPT/PLT can contain hundreds of nodes.
It must not be interpreted as hundreds of operational waypoints. Explicitly
pass each grid file with `--grid FILE` (repeat if needed). The same file in
`--data DIR` is skipped as normal data; it is loaded once with grid styles.
Canonical paths are deduplicated. There is deliberately no heuristic based
on the name or number of points. Other supported geodata file extensions are
also accepted by `--grid`. This is still only the experimental grid drawing,
without production grid labels or alignment.

The default marker mode is unchanged (`paths`). `--marker-sprites` renders
each distinct marker color/radius once per effective raster DPI, then draws
the small premultiplied RGBA sprite on the overlay. At most 256 sprites / 4 MiB
of pixel storage are retained; other styles fall back to the original paths.
Sprites snap their centers to the nearest physical pixel (maximum 0.5 px
error per axis). Track and polygon paths, geometry, draw order, full-size
buffer and tile placement are unchanged. No new dependency.

For a controlled A/B test, first use the **exact same data and viewport**
as the S3.2 test, without changing classification. Run the same command
with and without `--marker-sprites` and compare the warm second replay.
Then specify the grid file(s) in both variants, for a more realistic workload:

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 55.518843 59.587983 --zoom 13 --perf \
  --data /path/to/data --grid /path/to/data/grid.gpx --marker-sprites
```

Remove `--marker-sprites` for the path baseline. Repeat `--grid` if lines
and nodes are separate files. The explicit grid option changes rendering
styles and counts; do not compare this changed workload as a pure speedup
from marker sprites. Use the same backend, camera, DPI and maximized size.

The additional `[perf] slint-s3 layers` report gives separate CPU timings
(mean/P95/max) for open track paths, polygons, grid lines, waypoint markers
and grid markers. Timers are taken around individual visible objects, so the
sum may be slightly below the overall `draw` time; culling and timer overhead
are not assigned to a category. Broken polygon parts count as track paths;
singleton track segments count as markers. Counts include submitted objects,
not only visible pixels. The sprite counters cover the whole replay; a warm
cache should have mainly hits and no builds. `max_sprite_bytes` is retained
sprite pixel storage, not total process RSS or VRAM. All prior limitations
of the benchmark (no GPU timing, timer updates are not actual FPS, missing
cached tiles) still apply.

## S3.4 — display-only track LOD A/B test

Keep the same real dataset, correctly classified grid file(s), source,
viewport/DPI, center and zoom as in S3.3. Enable `--marker-sprites` for both
runs. First run without `--track-lod` (full geometry), then with `--track-lod`:

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 55.518843 59.587983 --zoom 13 --perf \
  --data /path/to/data --grid /path/to/data/grid.gpx --marker-sprites --track-lod
```

Remove only `--track-lod` for the control. Use Reset and two Autotest runs
per configuration, and compare the warm second replay. No new dependency.

The optional mode uses bounded Douglas-Peucker simplification of open
non-grid track parts in projected f64 coordinates. The maximum distance
from each source vertex to its corresponding retained chord is 0.75
physical screen pixels at the current camera scale (including DPI, even
if the raster resolution is capped). The source geometry, endpoints and
separate track parts are preserved. No simplified line is stored in place
of the source. Detail is recalculated at each zoom, and small screen-space
excursions can disappear in the display only. Each simplification chunk
has at most 255 edges and shares its endpoint with the next; there is still
one path per original part, not multiple separately stroked chunks.
Polygons, grid lines, markers, antialiasing and stroke styles are unchanged.
There is no LOD cache yet: simplification work is included in track time.

`[perf] slint-s3 track_lod` reports mode, tolerance, source and submitted
track vertices summed over all rasterized updates, retained percentage,
maximum counts and mean/P95/max simplification time. The count excludes
polygons, grid lines and singleton track markers, and includes the offscreen
vertices of visible parts, just as the old full-path renderer did. The old
`max_vertices` continues to refer to source vertices of submitted parts.
`tracks_*_ms` in `layers` includes simplification, path building and drawing;
`lod_*_ms` is a subset, not an additional charge. Compare `replay`, `phases`,
`layers` and `track_lod` together. Check the appearance of tightly curved
tracks, small loops and endpoints by zooming in manually after the replay.
If simplification does not reduce total CPU time enough, further raster
work (grid simplification, clipping, spatial caches or a GPU path) must be
measured separately. Timer throughput still is not presentation FPS.


## S3.5 — native Slint grid path A/B test

Keep the same viewport, center, zoom, source, correctly classified data
and grid, and `--marker-sprites --track-lod`. Compare two warm replays
with and without `--native-grid`:

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 55.518843 59.587983 --zoom 13 --perf \
  --data /path/to/data --grid /path/to/data/grid.gpx \
  --marker-sprites --track-lod --native-grid
```

This mode submits only the grid lines to a Slint Path, below the raster
layer (tracks, polygons and all markers). Thus grid/track intersection
stacking differs intentionally from the old raster-only mode. Grid
coordinates are not simplified. Visible line segments are clipped to an
8 logical pixel padded viewport and separate parts/offscreen excursions
remain separate subpaths. Coordinates are expressed in logical pixels,
rounded to four decimal places; `fit: preserve` bypasses Slint
scaling and the half-stroke inset. The stroke is 1 logical px, with
round caps and joins. At
capped raster sizes the native grid can be sharper than the old grid.
No other raster styles change. Grids exceeding 50,000 source vertices
fall back to the original raster path; see startup `grid_mode`.

`[perf] slint-s3 native_grid` reports the actual mode, peak submitted
segment and command-byte counts, and time for creating and publishing the
command string. This is included in `overlay`/`total` but not `draw` or
`publish` in `phases` (those are raster-only). `grid_lines_*_ms` in
`layers` is the raster grid time and should be zero in native mode.
`max_parts` and `max_vertices` include native grid parts that submitted at
least one segment. Native rendering and SVG parsing performed later by
Slint are NOT measured by `prepare_*_ms`. Compare replay elapsed time and
update rate as well as CPU times, and inspect grid alignment, line width,
intersections and panning visually. Update rate is not presentation FPS.
Try the software backend separately to check Path rendering support.
If the tile cache is incomplete, use the same fixed viewport/cache for
both runs; missing tiles are not a geometry error. No new dependency.

## S3.6 - native Slint track paths A/B test

Keep the same real linear dataset, grid, backend, source, full-screen
viewport, DPI, camera and the previous `--marker-sprites --track-lod
--native-grid` options. Add only `--native-tracks` for the experiment:

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 55.518843 59.587983 --zoom 13 --perf \
  --data /path/to/data --grid /path/to/data/grid.gpx \
  --marker-sprites --track-lod --native-grid --native-tracks
```

Maximize, press Reset, then run Autotest twice without touching the map.
Use the second replay for comparison. Check that the logged center, zoom,
viewport, grid mode, marker mode and source vertex counts agree. Do not
compare a cold pass with a warm pass. Missing tiles are still a limitation
of the read-only cache, not a geometry error.

Each open non-grid part becomes a separately styled Slint Path, above
native grid lines and below the raster markers. Coordinates are clipped
in logical pixels with the same padded-viewport routine as the grid.
Source order, round caps/joins, original colors, logical line widths and
track LOD are preserved. No connecting chords across clipped excursions
or imported segment boundaries. At capped raster sizes, the native path
stroke may be sharper than the old raster stroke. The model updates rows
in place when visible part IDs are unchanged. The full-screen raster still
exists for markers; do not interpret this as an all-native renderer.

This isolated linear-scene experiment falls back to raster tracks if there
are polygon parts, if a raster grid would change layer ordering, or if
there are more than 100,000 track vertices or 2,048 track parts. Thus the
mixed `--stress` fixture is not suitable for this mode yet. Check startup
`track_mode=slint-path`; a fallback is reported explicitly with a reason.
The default mode and S1 are unchanged. No new dependencies.

`[perf] slint-s3 native_tracks` reports actual mode, peak submitted paths,
clipped segments, SVG command bytes, and mean/P95/max CPU preparation and
model publication time. It includes LOD work in native mode, and is part
of overlay/total time, but not the raster draw phase. `tracks_*_ms` in
`layers` is the raster track time, zero in native mode. Source/drawn vertex
counts in `track_lod` are still before segment clipping, so can be compared
with the previous raster LOD. `max_parts` and `max_vertices` include only
native parts with submitted segments. Native SVG parsing/rasterization
performed later by Slint, GPU transfer and presentation are not measured
by `prepare_*_ms`. Compare update throughput and inspect actual rendered
tracks, joins, colors, intersections, alignment and hide/show behavior.

## S3.6.1 - complete tile coverage before measuring

The production cache remains read-only. Slint and the desktop app can choose
neighbouring integer XYZ zoom levels for the same geographic viewport: the
existing desktop zoom formula includes a latitude cosine, while Slint uses
Mercator logical pixels. A wider Slint window also needs more tiles. Seeing a
map in the desktop app is therefore not proof of coverage at the Slint zoom.
Do not change either zoom formula as part of this performance experiment.

New optional `--fetch-missing` is restricted to OSM HOT, the same provider as
`--source osm` in the desktop app. It loads only missing, actually displayed
views, on one worker, at most two HTTP requests per second, with identification,
bounded image decoding and request timeouts. Any HTTP/decode/save failure
stops online requests for that process; do not repeatedly restart after a
rate-limit or refusal. No automatic sweep or download of an entire region or
stack of zoom levels. Respect provider usage conditions:
https://www.openstreetmap.fr/usage/.

Newly downloaded tiles are saved in the separate system cache `foxy-slint`
(e.g. `~/.cache/foxy-slint/osm/z/x/y.png`), with a freshness sidecar. The
ordinary `foxy` cache remains the preferred read-only source. Supplemental
files are used only while fresh when loaded from disk; explicit no-store,
no-cache and expired HTTP responses are refused. This is an experimental
snapshot cache, not a production HTTP revalidation or cleanup implementation.
Already decoded images are retained for the short test session. Closing the
window cancels further network dispatch; one bounded in-flight request may
finish. No new network activity is initiated during preparation or replay.

```sh
# New HTTP dependencies: update the lockfile once.
cargo test
cargo test --locked
# Substitute your actual data and grid paths.
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 55.518843 59.587983 --zoom 13 --perf \
  --data /path/to/data --grid /path/to/grid.gpx \
  --marker-sprites --track-lod --native-grid --native-tracks --fetch-missing
```

1. Maximize and Reset, let the displayed tiles finish loading.
2. Autotest first computes the exact union of XYZ keys for the base view and
   all 240 replay steps. It warms those keys from disk only, outside measured
   time, and waits for outstanding work to finish. If more than 256 distinct
   keys are needed, reduce window size or choose another zoom (the decoded
   tile cache is intentionally bounded).
3. If any tile is absent/invalid, the test does not run by default. The console
   lists exact `gap` paths and the toolbar displays the number of gaps. Click
   `К пробелу` (Show gap) to display one view covering as many gaps as possible.
   Let its downloads settle; repeat only as needed. The button does not itself
   initiate a sweep. With no `--fetch-missing`, it just displays the area.
4. Autotest returns to the original replay base after Show gap (unless the
   viewport changed), checks coverage again, and runs if all keys are ready.
   Run twice after coverage is complete, optionally restart without
   `--fetch-missing` for an entirely offline comparison.

Expected diagnostics: `[slint-cache] coverage required=N ready=N missing=0`,
`[perf] slint-cache replay network_attempts=0 network_loaded=0`, and in the
ordinary replay `incomplete_updates=0 disk_reads=0`. Preparation is excluded
from elapsed and CPU timings. For an intentionally blank or partial basemap
comparison only, `--allow-incomplete` restores permission to benchmark with
missing tiles; do not use that flag for the full-map comparison. No changes to
geometry rendering, LOD, replay trajectory or production application.

## S3.7 - native marker images without a full-size overlay

Add `--native-markers` to the successful S3.6.1 linear-scene command:

```sh
env SLINT_BACKEND=winit-femtovg cargo run --release --locked --bin slint-map -- \
  --source osm --center 55.518843 59.587983 --zoom 13 --perf \
  --data /path/to/data --grid /path/to/grid.gpx \
  --marker-sprites --track-lod --native-grid --native-tracks --native-markers
```

Remove only `--native-markers` for the control. Use the same backend,
maximized viewport/DPI, Reset and two Autotest runs. Use the already populated
supplemental tile cache (read without network); if needed, follow S3.6.1's
interactive coverage preparation before measuring. Require zero missing tiles,
disk reads and network attempts in both measured runs.

Each visible marker becomes one positioned Slint Image above the lines. The
small premultiplied RGBA image is cached by color and marker kind, at the same
effective DPI as the old sprite mode. Markers preserve input order, padded
culling, size and reference pixel snapping. The same image handle is reused
by every marker with that style; changing effective DPI invalidates the image
cache. When visible IDs match, model rows update in place. The viewport clips
the images; verify alignment, appearance and overlapping markers visually.

This mode requires working native tracks (and a native grid if grid lines
exist). It does not allocate or publish a full-viewport geometry raster. The
Raster value is only a reference size for LOD and sprite placement, including
the previous raster size cap. The scene must fit the existing native track
limits, plus at most 4,096 markers and 256 marker styles. At the maximum
accepted DPI 16, the cached source sprite pixels need less than 22 MiB.
This bound excludes the toolkit's internal textures, UI items and model
storage. If a limit is exceeded or a sprite cannot be prepared, use the
existing raster path with a console explanation, not a partially drawn scene.
No change to the tile cache, replay motion, Slint version or dependencies.

Expected diagnostics with native markers active:
- `slint-s3 replay`: `rasterized_updates=0 buffer=0x0`;
- `slint-s3 phases`: zero allocate/clear/draw/publish for the full raster;
- `slint-s3 native_markers`: `mode=slint-image native_updates=240`, maximum
  submitted image count, cached source sprite bytes and CPU preparation
  mean/P95/max. Reference dimensions describe the virtual raster only.
  A runtime fallback within a measured pass reports `mixed-fallback`.

CPU preparation time includes marker placement and model publication but
not Slint's deferred image rendering, native Path rendering, GPU work or
presentation. Compare overall replay throughput as well as CPU timing, and
inspect the actual output. This remains a linear-scene experiment, without
polygon migration or labels/selection/editing. S1 and the production app
remain unchanged. No lockfile update needed.

## S3.13: compact transparent line tiles (optional)

Use the S3.11 tiled-grid-markers mode and S3.12 `--frame-probe`. Compare
identical full-size replays with and without `--compact-line-tiles`. The
new option removes only fully transparent outer margins of cached 512px
line images, preserving all nonzero-alpha pixels and a two-pixel clear
margin where available. Tile IDs, world scale, LOD and rasterization are
unchanged. The cropped image is placed using the original tile transform.
Check the alignment, antialiasing and tile boundaries during pan/zoom.

`[perf] slint-s3 line_tile_quads` reports the estimated sum of visible
line-image rectangle areas in physical megapixels per published update,
with and without cropping. This is a geometric estimate, not GPU work or
an alpha-coverage measurement. `max_cache_mib` counts cached image pixel
bytes, not GPU memory or temporary rasterization buffers. Compare those
numbers with `rendered_fps` and `render_wall_*` from the frame probe.

## S3.14: variable line tile size (optional)

Keep `--tiled-lines --tiled-grid-markers --compact-line-tiles --frame-probe`
(and the usual native grid/track/marker options). Compare `--line-tile-size 512`,
`--line-tile-size 256` and `--line-tile-size 128` at the same maximized size,
DPI, camera, backend and data. Omit the new option to retain the 512px default.
The smaller tiles use exactly the same reference raster scale, zoom band,
LOD and marker sizes; only the world-aligned partition changes. Inspect tile
edges, thin lines, and node symbols during pan and zoom. This experiment
trades potentially less transparent area for more image instances and tile
builds; neither an FPS improvement nor pixel-identical filtered output at
fractional zoom is guaranteed.

The cache's conservative entry limits are 128, 512 and 2048 respectively,
including empty tiles, so the worst-case cached source RGBA pixel budget
remains 128 MiB at every size (excluding transient buffers, model items and
GPU resources). Coverage for each size is warmed outside the measured replay.
`line_tile_coverage` reports the tile side, capacity and preparation time.
Compare `line_tile_quads` (`side`, `mean_images`, `shown_mean_mpix`),
`line_tiles` (`max_images`, `max_entries`, `max_cache_mib`, `builds`) and
`slint-frame-probe`. Require 240 measured samples and zero line tile builds
in every warmed run. Compare absolute shown area across sizes: the percentage
reduction is relative to that size's own nonempty full-tile rectangles.
Smaller tiles may increase cold build cost; measure coverage preparation
separately. Basemap tile size and cache, production app, dependencies and
replay timing are unchanged.

## S3.14.1: compact replay log (optional)

Add `--perf-summary` to the same experiment command. It automatically enables
`--frame-probe`, suppresses the periodic application `[perf] slint-s2 update`
lines and replaces the normal successful replay report with one
`[perf] slint-summary` line. Startup, cache coverage, warnings and cancellation
messages remain available. The Slint library's own performance output is not
controlled here; unset `SLINT_DEBUG_PERFORMANCE` if not needed (use the same
setting for every compared run). The summary records the *requested* backend,
not a detection of the actual renderer. `status=unavailable` means the frame
notifier could not be installed; `status=no-frames` means no completed renderer
callbacks were observed. Neither is a measurement of displayed FPS.

For warm comparisons, share only the summary of the second replay for each
configuration. To investigate cold-cache costs, also share `line_tile_coverage`
and `slint-cache coverage`. If a replay fails, include the cancellation or
error instead. Omit `--perf-summary` for the previous full diagnostic report.
Rendering, caching, replay motion, dependencies and the default tile size
are unchanged.

## S3.15: precomposited XYZ tiles (optional)

Keep the S3.14 flags (including `--perf-summary` for one-line reports) and
add `--composited-tiles`. This requires `--tiled-lines --tiled-grid-markers`
and the supported native linear-scene modes. For every loaded 256px XYZ
base tile, rasterize static tracks, grid lines and grid nodes at a 512px
reference size aligned to that XYZ level. Where there is ink, resize the
opaque base image to 512px, blend the premultiplied overlay over it once,
and cache the result. Unaffected tiles keep the original image handle.
Ordinary waypoints are still native marker images. Hiding geometry returns
to the original base images. No production cache files are changed.

This is a fixed-resolution comparison, not a production tile pipeline.
The 512px raster is tied to the integer XYZ zoom rather than the previous
line-tile reference scale; LOD, filtering, stroke/marker appearance and
seams at fractional zoom can differ slightly. The old `--line-tile-size`
and `--compact-line-tiles` settings apply only to the separate fallback.
Use an integer starting zoom, a single XYZ level throughout the replay,
complete opaque base coverage and a DPI/zoom combination that does not
magnify beyond 512px. If these conditions fail, the interactive view falls
back to separate layers; the experimental replay is cancelled instead of
reporting mixed modes. Linear scenes only, as before.

The composite cache is RAM-only, at most 128 entries including empty ones
(up to 128 MiB of composed source pixels), separate from the original base
cache and the possible fallback line cache. A new base decode invalidates
the corresponding entry; a new XYZ level replaces the active composite
cache. Rasterizing/resizing/blending is synchronous in this experiment,
including when first visiting new tiles. It can therefore cause stalls;
the replay prewarms its full coverage outside the measured interval.
Do not treat this mode as the default or as a mobile memory optimization.

Compare the same window, camera, data, backend and compact line-tile size
with and without `--composited-tiles`. Inspect alignment, text/imagery
filtering, tile seams, grid nodes and geometry visibility toggling. The
summary should show `mode=xyz-composited`, `composite_updates=240` and
`composite_builds=0` for a warmed run. `composite_mean_baked` is the mean
number of replaced map images, `composite_mean_images` is the mean total
number of base/composed images (excluding independent waypoints).
`composite_cache_mib` is only the peak composed pixel cache during prewarm
and replay, not process or GPU memory. `composite_warm_ms` measures the
prewarm step; `composite_lifetime_builds` and `composite_lifetime_build_ms`
include successful tile builds since launch, including the initial view.
`composite_prepare_mean_ms` is inside `cpu_base_mean_ms` and the total
CPU measurement; do not add it again. `max_track_drawn` helps compare the
LOD of the separate and composed modes. Run once with a fresh process and
again after warming if assessing cold cost. Use the same Slint debugging
settings across runs. No new dependencies or changes to the Iced app.


## S3.16: cold geometry cache replay (optional)

Use the separate line-tile renderer with `--perf-summary` and optionally
`--cold-line-cache` (requires `--tiled-lines`, conflicts with
`--composited-tiles`). Keep geometry visible for this comparison. With the
new option, the XYZ base coverage is still preloaded from disk, but the
line-tile replay prewarm is skipped. At the first measured update, discard
the in-memory line cache and construct its reference scene at the replay
base zoom. Generate only the requested visible tiles synchronously as the
unchanged replay proceeds. This measures the cost of a new geometry scene
and subsequently encountered tiles; it does not measure a cold disk cache,
network loading, import, or a zoom-band crossing. It does not delete any
files. Interactive behavior outside the replay is unchanged.

Run at the same camera, window, DPI and tile size with and without the new
flag. Repeat the test to check variability; every cold replay clears the
line cache again. Prefer an ordinary working window as well as a large
stress-test window. Share the `[perf] slint-summary` line. New fields for
separate line tiles: `line_cache=warm|cold`, `line_first_ms`,
`line_prepare_p95_ms`, `line_prepare_max_ms`, `line_build_updates`,
`line_max_builds_per_update` and `cpu_over_16ms`. Build counts include empty
entries, and line preparation includes scene construction and model
publication. `cpu_over_16ms` counts measured total CPU updates exceeding the
16 ms timer interval; it is not the number of missed displayed frames.
`line_first_ms` includes the initial cold scene construction when enabled.
No new dependencies, rendering algorithm or change to the Iced app.

## S3.17: mixed geometry in transparent tiles

The existing `--tiled-lines` mode now accepts closed polygon parts as well
as grid lines and open tracks. No additional switch is needed. Mixed
scenes use the same transparent tile cache, optional compact images and
LOD for open tracks only. The polygon fill uses the existing raster
renderer conventions (EvenOdd, alpha 64); the original closed outline
keeps its color and width. Fill and outline are clipped separately in
expanded tiles, then cropped, so a tile boundary must not become an
outline. The order is polygons, grid lines, open tracks, cached grid nodes,
then independent markers. This retains the existing grid-before-tracks
convention for the tiled renderer; the old full raster draws open parts
in source order. Existing import limitations (including separate rings,
no new hole grouping or hatching) remain unchanged.

Mixed scenes use a full raster fallback if tiles cannot be prepared.
The experimental `--composited-tiles` remains restricted to linear scenes.
The native marker limits still apply. The linear tile renderer and other
launch modes remain available without new dependencies.

For a deterministic mixed scene, replace ALL `--data` and `--grid`
arguments with `--stress 10000`, retaining the same map source, cache,
center and zoom. This fixture has 12 polygon parts, 10 tracks, grid
lines and markers. Use `--perf-summary` and compare the ordinary full
raster (remove all native/tile/cache flags including `--cold-line-cache`,
keep `--marker-sprites --track-lod`) against the existing tiled flags.
Use an ordinary working window and the same camera. Check the fill,
closed outlines, tile edges, zooming and the geometry visibility button.
The summary field `max_polygon_parts` counts the maximum submitted
polygon parts (whole reference scene for tile mode, visible parts for
raster mode); it does not count polygons intersecting the viewport in
all modes. Expect 12 in the tiled fixture and `rasterized_updates=0`.
The new tests check a filled and unfilled ring, the real closing edge,
no artificial borders in an interior tile, and a concave ring across
multiple tile boundaries. The Iced application is unchanged.

## S3.18: wide zoom replay (optional)

Keep the normal separate line-tile flags, for example `--marker-sprites
--track-lod --native-grid --native-tracks --native-markers --tiled-lines
--tiled-grid-markers --compact-line-tiles --line-tile-size 256 --perf-summary`,
and add `--wide-zoom-replay`. Use the real geodata or the mixed fixture.
The 240-step replay now holds the map centre fixed, zooms in by 1.25
levels and smoothly returns to the start (zooms out first if the initial
zoom is above 17.75). At base zoom 13 this exercises XYZ levels 13 and 14
and multiple geometry reference bands. It implies `--cold-line-cache`,
requires `--tiled-lines`, and conflicts with `--composited-tiles`.
Without the flag the original trajectory and cache behavior are unchanged.

Use the same viewport, source, camera and data for each run. Start with an
ordinary window: the union of all XYZ coverage must still fit in the
existing 256-entry base cache. The existing offline preflight and gap-view
button follow the selected trajectory; there is no automatic downloading.
If preparation reports gaps, use a region with both levels cached or
preload the needed levels in the ordinary FoxyXplorer app. If coverage
exceeds capacity, reduce the window. Do not use incomplete coverage to
compare rendering FPS. Each run resets only the in-memory line cache,
then measures normal band replacement and new tile generation; it does
not alter interactive navigation or any on-disk files.

The compact summary adds `replay_path`, `zoom_min`, `zoom_max`,
`xyz_level_switches` (transitions between measured updates),
`line_band_switches` (reference-band changes after the first tile sample),
and `line_band_switch_max_ms` (largest measured line preparation on such
a change, zero if none). `line_first_ms` remains separate. These times
include scene selection, tile generation and publication, not just
rasterization. `reference_zoom` still describes the first sample, not the
whole trajectory. The original verbose report also includes the new
fields. This is a diagnostic only, without new dependencies, rendering
optimizations or changes to the Iced application.

## S3.19: optional recent zoom-band cache

Add `--multi-band-cache` to the separate tile renderer. The original
single-band cache remains the default; the new flag also works during
ordinary navigation. Keep an accepting active band. On a crossing, reuse
an accepting recent band (closest reference zoom, most recent on a tie),
or construct one using the original raster DPI and LOD rules. Geometry is
immutable in this prototype; DPI and LOD changes invalidate all bands.
Every cold replay still clears all cached bands before the first update.

At most five bands (one active and four inactive) are held after a
successful frame. All share the original size-dependent entry limit
(including empty entries), hence at most 128 MiB of cached full tile
pixels in total, not per band. When room is needed, discard whole inactive
bands oldest first; the active view keeps the existing eviction policy.
Retained prepared scenes are additionally limited to 32 MiB of estimated
owned vector heap storage, excluding the active scene. These budgets do
not include original geodata, allocator/model overhead or GPU resources.
There is no background rendering or prewarming of additional zoom bands.
New bands or missing tiles can still stall the UI.

Compare the S3.18 wide zoom replay with and without `--multi-band-cache`,
using the same ordinary window, camera, inputs, backend and tile size 256.
Keep `--wide-zoom-replay --perf-summary` and all existing tile flags; do
not use `--composited-tiles`. The base map remains preloaded. Send the two
`[perf] slint-summary` lines. `line_band_cache=single|multi` identifies the
mode; `line_band_reuses` counts selections of retained bands during the
measured pass; `line_peak_bands` is the maximum active plus retained count;
`line_total_cache_mib` is the peak sum of cached pixel payloads over all
bands. The previous `max_cache_mib` still describes the active band only.
`line_band_switches` now includes both new and reused bands. Look for fewer
builds, fewer CPU updates over 16 ms and smaller frame stalls; FPS and
memory are also relevant. No change to the base cache or Iced application.

## S3.20: optional spatial blocks for open paths

Add `--line-block-culling` to the separate tile renderer. After the existing
LOD step, split long open paths into consecutive blocks of at most 128 edges
with shared endpoints and conservative world bounds. During generation of
an individual tile, reject blocks wholly outside its padded clipping area.
The surviving edges still go through the original clipping and stroke path
in their original order, preserving joins across blocks. A rejected block
resets the join flag just as the rejected edges would have. Polygon fills and
outlines, marker drawing, tile size, raster DPI, LOD, band selection and
cache limits are unchanged; the extra block storage counts towards the
retained scene budget. No new dependencies or Iced changes.

Compare two cold wide-zoom replays in the SAME ordinary window with the
existing 256-pixel compact tiles, `--multi-band-cache --wide-zoom-replay
--perf-summary`, without/with `--line-block-culling`. The summary reports
`line_block_culling=off|on`, `line_edges_tested` (open-path edges sent through
fine clipping) and `line_edges_skipped` (edges rejected by the new coarse
bounds, not whole-part culling). These counts sum work over generated tiles
only, and exclude polygon edges. `line_build_work_ms` sums the time in the
tile ensure routine for measured updates with builds, excluding scene
selection/preparation and model publication. Use these together with
`line_first_ms`, `line_band_switch_max_ms`, `cpu_over_16ms` and frame
intervals to assess whether the optimization helps. The new unit test
compares the exact raster bytes and fine/coarse edge counts for long
paths with and without LOD at several tile sizes. Check visual continuity
of real tracks during zooming and panning as usual.

## D2.3b: shared XYZ camera

The bounded XYZ camera, viewport, tile IDs and DPI-aware placement now live
in `foxy-core::map::xyz`. The local `map.rs` is a compatibility facade plus
the original replay trajectories. Pan, zoom, tile selection and replay
policies are unchanged. The production Iced Mercator view remains unbounded
according to its existing policy; `Camera::from_mercator` explicitly rejects
views outside the prototype's supported range, rather than silently clipping.
The Cargo workspace and session format remain unchanged. After the path
dependency is added, allow Cargo to update the existing lockfile before
running locked builds. Camera unit tests now run in `foxy-core`; replay
tests remain in the `slint-map` binary.

## D3.1 — desktop shell (separate entrypoint)

The new desktop shell does not replace S1 (`foxy-slint`, still the default)
or S2/S3 (`slint-map`). Android and Iced remain unchanged. The shell follows
Iced's layout: top toolbar, left tools, map, resizable right sidebar with maps,
tracks/areas and waypoints, and bottom status/attribution. Use the `EN/RU`
and dark/light buttons, drag the separator, and toggle the sidebar. The
language, theme, sidebar visibility and width are saved only after a normal
window close if changed, in `dirs::config_dir()/foxy-slint-dev/desktop-prefs.txt`
(on Linux normally `~/.config/foxy-slint-dev/desktop-prefs.txt`). No production
settings, autosave, keyring or service startup is involved.

From the repository root:

```sh
cargo test --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer -- --session "/path/to/copy.foxy"
```

D3.1 reads only OSM HOT tiles from the existing `dirs::cache_dir()/foxy` cache
(and unexpired experimental `foxy-slint` supplemental tiles); no writes or HTTP.
`--cache DIR` changes the primary read-only cache root, expected to contain
`osm/Z/X/Y.png`. Default view is the earlier test center (55.518843,59.587983,
zoom 13). The shared XYZ camera pans with LMB and zooms at the mouse cursor;
`+/-` use the center, Reset restores the initial camera, Refresh map retries
missing tiles. Missing coverage remains blank. D4 replaces this temporary
reader with the production map/cache subsystem; it is not the final map API.

Optional `--session FILE` explicitly reads the file via `foxy-core` and displays
its names and visibility flags in virtualized read-only lists. It restores
its camera if representable by the bounded XYZ model; otherwise a notice
identifies the fallback camera. This does not restore layers, kit, geometry,
selection or services, and no session files are created or modified. Use a copy
of a real session for testing. A bad session file returns an error rather than
silently starting from an empty session. At D3.1 the import/session UI and
editing buttons were intentionally disabled. D3.1.1 enables read-only session
opening. The full session lifecycle,
geometry and editing remain in D5/D6.

D3.1.1 enables the native Open session button (same read-only reader as
`--session`). Cancelling preserves the current preview; a bad file leaves the
previous lists and camera intact and reports the error in the status area.
Reset returns to the last successfully opened session's camera (or the default
if outside the supported XYZ range). No session write or startup restore is
performed. The modal chooser uses `rfd` 0.14, XDG portal on Linux (KDE/GNOME
portal backend required), and system dialogs on Windows/macOS. Its Linux
async-std feature is intentional for the standalone Slint executable; align
runtime features with Iced when merging the workspace. The file selection
and session decode are synchronous for this initial preview.

The splitter now permits 180 logical pixels up to the available width minus
320 logical pixels (including 200 for the map); shrinking the main window
constrains the effective sidebar width without losing the desired width.
Window preferences also store the last normal client size in logical pixels
and the maximized flag. They are captured before a normal window close; old
preferences without these fields retain the previous default 1200 x 800.
Restoring size/maximized state is subject to window-manager constraints;
window position is not saved. Commit the regenerated lockfile after testing.

Check window resizing, splitter, sidebar hiding, RU/EN, both themes, restart
persistence, offline navigation and the read-only lists/camera. The standalone
`.github/workflows/slint-desktop-ci.yml` checks the core and all desktop binaries
on Linux, Windows and macOS, and runs desktop unit tests and the `--help`
entrypoint. It runs on relevant pushes to `experiment-slint` and supports manual
triggering when GitHub makes the workflow available. It does not publish
releases or open a GUI; actual window/rendering smoke tests on each OS remain
necessary. Commit updated lockfiles after local Cargo verification.

### D3.2a — read-only desktop geometry preview

Opening a session (CLI or native chooser) now projects its embedded visible
tracks, areas and waypoints directly into the S3 geometry engine; original
source paths are never followed. Hidden objects remain in the lists but do not
render. Click a list row to center at its valid projected bounds (or point),
without changing zoom, visibility, selection or the session file. Reset still
restores the original session camera. A missing/invalid object has no center.
Antimeridian-crossing tracks use the first valid longitude rather than the
opposite side of the world; the single-world camera is unchanged.

The A4.3 background worker builds compact 256px tiles with multi-band cache,
LOD and 128 MiB cache budget, at desktop display density (no 2.5 mobile cap).
While a job is pending the previous snapshot is reprojected. The status shows
line tiles / marker images, pixel-cache MiB and an ellipsis during preparation.
The timer polls the worker even when the camera and base tiles are unchanged.
A worker or sprite-limit failure uses the existing bounded synchronous raster
fallback for that session. Loading another session drops its predecessor's
worker and displayed rows; one old in-flight job may finish but its result is
never displayed. Session decode and initial geometry projection still run in
the UI callback. Sessions exceeding the experimental 5M visible vertex/marker
limit retain lists and navigation, with a geometry-unavailable message.

Preview styles: RGB line color, widths limited to 1–8 logical px, polygons
and stored area contours with simple translucent fill, and basic waypoint
sprites. Dash patterns, hatching, rich symbols, labels, reference grids, Wiki
and other map layers are deferred to D4–D6. The OSM cache stays offline and
read-only, and session files and production profile are not written. S3 replay
and Android rendering paths are unchanged. No new dependencies.

```sh
cargo test --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
```

### D3.2b — desktop list filtering and visibility preview

Both virtualized lists now have independent name filters. The matcher is the
same as in Iced (moved unchanged into `foxy-core::search_text`), including
case-insensitive Cyrillic/Latin transliteration. A filtered row retains its
original session index, so centering and visibility always target the actual
object. The heading shows matching/total counts; clearing a filter restores
all rows. Filtering only changes the lists, not the map.

Click the circle in a row to show/hide that object; the All button toggles
all objects of that kind, not only filtered rows. These use the existing core
visibility commands and only affect the in-memory preview. Clicking the name
still centers the camera without changing zoom or visibility. Reopening the
session restores its saved visibility and clears both filters. No session
writes, undo history, editing or synchronization are enabled.

D4.2b.2 changes visibility publication to a double-buffered preview. The
old geometry stays displayed while a detached replacement builds complete
coverage for the current camera. Rapid clicks are coalesced for 32 ms and
obsolete jobs drain before replacement; only the latest visibility state
is published. While waiting, the previous display follows the camera, with
unchanged marker sizes, and the status shows an ellipsis. Newly hidden
objects can remain visible until the swap, and newly exposed map areas may
lack geometry during fast navigation. Opening a different session still
clears the previous session immediately. The old raster pixels can briefly
remain referenced beyond the normal cache budget. Initial projection is
still synchronous; the geometry cache still rebuilds on visibility changes.
Camera-only navigation uses the existing background cache.
No dependencies or session format changes. Iced uses a compatibility facade
for its existing name matcher; the Android and S3 prototypes are unchanged.

```sh
cargo test --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
```

### D4.1b — production XYZ tile service in the desktop shell

Select OSM HOT, OpenTopoMap.cz, Sentinel-2 or ESRI in Maps. Network is off
at every startup; offline preview reads the existing primary cache, with
fresh supplemental experiment tiles as fallback, without writing or deleting
any files. Enable Network to use `foxy-services::online_tiles` including its
HTTP freshness/validators, 304 handling, decoding and error policy. Only the
current viewport is requested; the center is prioritized. Up to four jobs
(two for OTM) can run at once. HOT requests are paced at 250 ms intervals at
the HTTP dispatch point (fresh disk hits do not wait). OTM requests have a
10-second HTTP deadline (30 seconds for the other sources). OTM cooldown
survives layer switches. Failed tiles are retried after a delay; Refresh map resets
in-memory entries/retries but respects HTTP freshness and OTM cooldown.

The normal cache root is the same as Iced (`dirs::cache_dir()/foxy`), with
identical provider subdirectories and metadata. **When Network is on it can
write, replace, or remove tile/validator pairs in that cache. Do not run
Iced and the online Slint shell against the same root concurrently.** For
an isolated test use `--cache /path/to/another-cache` (no need to create it
in advance). Automatic disk cache cleanup is deliberately not yet run by
the Slint shell. The online service does not use experimental supplemental
files for HTTP cache lookups. Offline preview is not an HTTP freshness check;
when online, stale/invalid files follow the production HTTP policy.

Disk I/O, network and decoding run on a Tokio worker pool. Slint images stay
on the UI thread. Obsolete jobs are cancelled and keep a slot until finished;
results from a previous provider/mode cannot enter the new layer. A synchronous
file write already in progress may complete after disabling network. When
leaving a tile, images that are no longer reusable according to HTTP policy
are evicted. The decoded/display memory cache has soft limits of 256 entries
and 128 MiB estimated bytes; visible images are protected from LRU eviction.
Provider changes and network toggles clear the old image cache; brief gaps are
expected. Basemap selection and Network state are not stored in preferences;
opening a session still does not select embedded/local map layers or write
session data. The Iced adapter still calls the original unpaced service API.
S3 and Android prototypes retain their existing cache behavior. CI and the
workspace layout are unchanged.

```sh
cargo test --release --manifest-path foxy-services/Cargo.toml
cargo test --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
```

### D4.2b — local OZF2 map kits

Use **Map kit** / **Комплект** to select the kit directory (not the OZF file).
The shared read-only `foxy-services::local_kit` loader discovers calibrated
Mercator `.map`/`.ozf2` pairs, including nested Maps folders. A mapless work
kit with `10-Tracks` is also accepted. An invalid kit leaves the old view
unchanged; details are logged as `[desktop-ozf]`. Headers and grid discovery
are read in the chooser callback, but raster blocks are decoded off-thread.

The first usable raster is selected and fitted to the map area. The combo
box lists the maps of the current kit; switching maps preserves the camera.
**Fit map** / **К карте** fits the selected raster. OZF2 and the four XYZ
providers are mutually exclusive basemaps. Network scheduling stops when
OZF2 is selected (a write already running may complete); network stays off
until explicitly enabled again. **Refresh map** resets the decoded OZF cache.
Existing session geometry and object lists are retained when opening a kit.
The selected kit and map are not restored automatically yet; no session,
kit, source raster, grid or production preference is modified. Grid and Wiki
rendering are deferred to D4.4/D4.6, and the camera is still limited to XYZ
zoom 0–19. Mapless kits do not replace the camera or load tracks automatically.

The shared `local_raster` service uses the original Iced 0.97 level-selection
threshold and the calibrated Web Mercator transform. Native 64×64 tiles are
assembled into blocks up to 256×256 for near-north-up rasters, with cropped
edge dimensions and shared physical-pixel rounding. Rotated/skewed rasters
retain 64×64 tiles and the Iced-style axis-aligned rectangle approximation;
this is not full affine reprojection. For normal north-up maps the placement
is derived from the calibrated raster coordinates. Failed native tiles are
transparent, so other tiles in a block are retained. The status shows ready,
waiting and failed **blocks** (a partially corrupt block counts as both ready
and failed). The viewport uses at most 512 blocks, falling back to a coarser
level if necessary. If even the coarsest level exceeds the limit, zoom in.

As of D4.2b.2 one decoder thread per opened kit owns the OZF handles and
reads at most 32 blocks per batch. Only one batch is outstanding. The UI
publishes the entire resolved visible viewport at once, not individual
center-first batches. Failed blocks are terminal and do not hold the swap.
While waiting, the previous completed view of the same map follows camera
movement and zoom; new territory may be blank until the full swap. A new
kit, map or provider never shows the old map as a preview. Ready counts show
decoded blocks, not necessarily already displayed blocks. The memory cache
retains its 128 MiB / 2048 entry target, with visible blocks protected. The
last published view can temporarily hold extra images beyond this budget.
Slint images remain UI-thread-only. This is a viewport-level swap, not a
full-file decode; the first cold view may take longer to appear.
No external Cargo dependency, Iced behavior, CI or workspace change.

```sh
cargo test --release --manifest-path foxy-services/Cargo.toml
cargo test --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
```

### D4.3b — Garmin IMG desktop preview

In **Maps** / **Карты**, choose **IMG…** and select a Garmin `.img` file.
The shared `foxy-services::garmin_render` reader opens the file in a worker.
Like Iced, opening an IMG preserves the current camera and existing session
objects; **Fit IMG** / **К IMG** centers and fits the map explicitly. The
**IMG** button switches back to the last successfully opened map. The IMG,
OZF2 and four XYZ providers are mutually exclusive. Selecting IMG disables
network scheduling (already running disk/HTTP work may complete). Switching
away cancels rendering, not an already requested file open, so the file may
finish opening without automatically taking over the selected basemap.
A newer file choice cancels the previous job and supersedes its result.
If opening fails, the last valid IMG reader is retained; the error is shown
in the status and console. No IMG file or search sidecar is written.

The shared renderer retains its original tile/label caches and LOD policy.
Slint only displays complete RGBA frames. The last completed frame follows
camera motion; at most one older same-scale frame can fill exposed areas.
The render pipeline uses a single cancellable CPU slot with no backlog of
camera positions. As in Iced, the render uses logical rather than physical
pixels, and includes the shared pan reserve where possible. Very wide
viewports are rendered at reduced density to stay below the IMG size limit,
while preserving their geographic extent. Slint constructs the image on the
UI thread. The CPU render timing is logged as `[desktop-img] frame=...` and
excludes that conversion and GPU upload. While a new frame is being built,
new territory can briefly be blank and a previous zoom can look soft.

A hover label near the pointer, constrained to the viewport, uses the same
feature index as the Iced renderer. Hit testing uses the displayed image bounds, with the
original scale restriction; stale zoom labels are not interactive. The
map's OpenStreetMap / LizaAlert style credits are retained when applicable.
Use **Refresh map** to rebuild the IMG render caches. A failed view is not
retried continuously; moving, reselecting IMG or refreshing requests a new
render. Global search/index sidecars, restoring the chosen IMG at startup,
and settings integration are deferred to later steps. The camera remains
bounded to XYZ zoom 0–19. The `garmin-img` feature is enabled in the desktop
Slint manifest; the existing Iced and Android entrypoints, CI, and workspace
layout are unchanged.

```sh
cargo test --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
cargo run --release --manifest-path foxy-slint/Cargo.toml --bin foxyxplorer
```

### D4.3b.3 — event-driven Garmin camera by default

The already-tested D4.3b.2 event-camera path is now the default for IMG.
Mouse input repositions the displayed IMG and geometry immediately; the
existing GUI timer still schedules and collects background render jobs.
Other basemaps retain their previous behavior. No raster quality, cache
policy, dependencies or workspace changes.

Use `--img-perf` to inspect the existing diagnostic counters. The startup
line reports `camera_mode=events`. For a timer-based comparison use
`--img-perf --img-timer-camera`; the previous `--img-event-camera` flag
remains accepted as an explicit selection of the default mode. If both
camera flags are specified, the last one wins.

### XYZ diagnostics (desktop)

Run the release executable with the opt-in environment variable:
```sh
FOXY_TILE_DIAGNOSTICS=1 foxyxplorer --cache "$(mktemp -d)" 2>&1 | tee xyz-timing.log
```
The temporary cache has no existing map tiles and keeps the ordinary cache
untouched. To compare sources, hold the same viewport and zoom (z14 or below),
switch between providers and wait for `[xyz-view-done]` before the next switch.
Then repeat using the same view to check warm-cache performance. Disable
diagnostics by omitting the variable; Android is unchanged.

- `[xyz-view]`: visible tile count, memory-cache hits, scheduler limit, connection pooling (off for the OTM experiment).
- `[xyz-tile]`: per-task timings in milliseconds; visible-to-submit (includes
  preceding retry time for a retried tile), worker-queue time, local read and
  decode, metadata lookup, provider wait, HTTP headers (includes connection),
  body transfer, image decode, cache write, total worker time, HTTP status,
  bytes, and outcome (download, fresh-cache, revalidated, stale-cache, error,
  or cancelled). A dash denotes an unused phase.
- `[xyz-image]`: time to create the Slint image on the GUI thread (not GPU rendering).
- `[xyz-view-done]`: time since the last visible tile-set change until all tiles
  are accounted for (ready or failed). After moving or switching maps, prefer
  a stable viewport for comparisons. Failed tiles may retry later.

The diagnostics do not change HTTP timeouts, cache policy or provider limits.

A6.6d: OTM uses a dedicated HTTP client with its connection pool disabled
(`pool_max_idle_per_host(0)`). The other providers still reuse connections.
The provider request limit, timeout, retry and cache policies from A6.6c
remain unchanged.
