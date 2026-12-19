# FoxyXplorer Slint Android A5.1

## Открытие локальной карты Garmin IMG

Для первой проверки нужны ARM64-устройство, JDK и инструменты из раздела
[Linux host setup](#linux-host-setup). Используйте cargo-apk2 с поддержкой
`java_sources`. В каталоге `foxy-slint-android` выполните

```sh
cargo apk2 run --target aarch64-linux-android --lib
```

Для оценки скорости отрисовки используйте оптимизированную сборку по инструкции A3.1.

1. Поместите в «Загрузки» локальную карту `.img`, которая открывается в настольной версии.
   Импорт XYZ и геоданных для этого не требуется. Можно отключить интернет.
2. Нажмите «Открыть IMG». Выберите карту в системном диалоге. После первого
   кадра проверьте имя файла, изображение, число объектов и кириллицу подписей
   при приближении. Время над картой относится к отрисовке кадра.
3. Проверьте сдвиг, масштаб двумя пальцами и кнопками, поворот экрана и «Сброс».
   «Сброс» возвращает к полному охвату карты.
4. Отмените повторный выбор и попробуйте открыть повреждённый файл.
   В обоих случаях предыдущая карта должна остаться доступной.
5. Откройте вторую карту, затем нажмите «К XYZ». Должен восстановиться
   прежний вид XYZ с его геоданными. Диагностика IMG в logcat помечена
   `[android-img]`.

Системный диалог предоставляет доступ на чтение к выбранному файлу.
Нужен обычный файл с произвольным доступом. Потоки из облачных хранилищ
не поддерживаются. Выбор действует до закрытия карты или завершения приложения.
В режиме IMG тестовая геометрия XYZ и сценарии A4 скрыты.

`FoxyActivity.java` и `src/document.rs` отвечают за Android. На границу общего
загрузчика передаются открытый `std::fs::File` и отображаемое имя. Декодирование
выполняет `garminimg`, кадры строит `foxy-services::garmin_render`.
Ограничения формата те же, что на настольном компьютере.

## A1 — initial smoke test

An isolated Android smoke test. No map data, network access, production settings,
file permissions, or changes to the desktop crates. Slint stays pinned to 1.19.1.
A1 checks APK packaging, NativeActivity, fonts, touch, surface size and DPI.
It is not a map performance benchmark.

## Linux host setup

Install Android SDK Platform 36, Build-Tools, Platform-Tools, and NDK r30
(30.0.16248370) via the Android SDK Manager. Use a JDK (e.g. Android Studio's jbr).
The prebuilt Skia for Slint 1.19.1 requires NDK r30 or newer.

Adapt the SDK and JDK paths to your installation:

```sh
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_ROOT="$ANDROID_HOME/ndk/30.0.16248370"
export PATH="$ANDROID_HOME/platform-tools:$PATH"
# If javac is not on PATH, set JAVA_HOME to your JDK directory.
rustup target add aarch64-linux-android
cargo install cargo-apk2 --locked
```

Enable USB debugging, connect an ARM64 Android device (API 24 or newer),
and approve the USB debugging prompt. Check `adb devices` and
`adb shell getprop ro.product.cpu.abilist`. A1 initially targets arm64-v8a.

## Build and launch

From this directory:

```sh
cargo apk2 run --target aarch64-linux-android --lib
```

This is a debug APK; no release keystore is required. Commit the generated
Cargo.lock for reproducibility. A later performance experiment will use an
optimized build and the shared desktop map engine.

Check that the window appears, Cyrillic renders, both touch targets change
color, rotation updates the dimensions, and the app survives going to the
home screen and returning. A1.1 uses Window.safe-area-insets on all four
sides. Verify that neither the status bar nor the navigation bar overlaps
interactive content in portrait or landscape. The [android-a1] safe_insets_logical
line reports the logical insets whenever the dimensions, DPI, or insets change. If startup fails, collect crash output:

```sh
adb logcat -d -b crash
adb logcat -d -s slint RustStdout RustStderr AndroidRuntime
```

Slint Android setup: https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/

## A2: offline real XYZ basemap

A2 replaces the smoke-test screen with an offline map. It reuses `map.rs` and
`tile_cache.rs` from `foxy-slint/src` directly, including physical-pixel edge
rounding, background PNG/JPEG decoding and the bounded desktop LRU. The Android
APK does not request INTERNET permission and the cache worker is offline.
The map initially uses the desktop test centre (55.518843, 59.587983), zoom 13.
The zoom buttons are restricted to 13–14 (half-level steps); one-finger drag
uses the same logical coordinates as the desktop camera. Pinch, data overlays,
performance benchmarking, and mobile-specific cache budgets are later steps.

Build/install first (the debug package ID is unchanged):

```sh
cargo apk2 run --target aarch64-linux-android --lib
```

In another host terminal, from this directory, copy existing tiles only:

```sh
python3 tools/import_tiles.py
```

The helper defaults to `$XDG_CACHE_HOME/foxy` and `foxy-slint` (or `~/.cache/…`),
levels 13 and 14 around the test centre. `--cache` and `--extra` override paths.
It preserves the primary/supplemental layout and expiry records, copies no
expired supplemental tiles, requests nothing from the network and does not
modify host files. The archive is streamed via ADB `run-as` into the debug
app's private `files` directory. No root or shared-storage permission is needed.
Use only cached tiles you are permitted to transfer to your device. If a level
is unavailable, the helper reports it. Do not bulk-download tiles for this test.

Tap **Обновить** to retry previously missing tiles, or relaunch the APK. For
replacing already decoded images, relaunch. Check the centre, drag a short
way, tap +/−, reset, rotate, and background/resume. Empty regions indicate
absent or invalid local tiles; the screen reports loaded/missing/waiting.
Source tiles remain 256x256 and may look soft at high DPI: this is intentional
for comparison with the desktop math, not a final mobile map-quality choice.
Share one screenshot and the settled `[android-a2]` line, plus any crash log.

## A2.1: pinch zoom

The map wraps its existing drag area in Slint's built-in
`ScaleRotateGestureHandler`. Successive scale ratios and the moving centroid
are sent to the shared camera in logical viewport pixels. Rotation is ignored.
Pinch is limited to zoom 13–14; reversing at a limit responds immediately.
When a pinch starts, the ordinary drag is cancelled; if a finger remains down
at the end, lift it and start a fresh drag rather than jumping to its position.
No dependencies, Android permissions or tile import steps have changed.

Rebuild and run as above. With local coverage for both levels, test a slow
pinch around a recognizable off-centre landmark, two-finger translation,
repeated zoom in/out, one-finger drag before/after a pinch, and rotation of
the device. Verify that +/− and reset still work. Missing XYZ coverage can
still cause blank tiles at the level transition; this is not a pinch error.
A gesture end is logged as `[android-a2.1] pinch_end ...`. The common camera
math has a unit test for moving the zoom anchor (including at fixed zoom).


## A2.2: on-demand HTTPS for the current view

A2.2 adds INTERNET permission and reuses the existing desktop network worker
without changing the common cache or dependencies. The default is offline
viewing. Tap **Загрузить** (Fetch) to fill missing tiles of the currently
visible map at zoom 13–14, or **Стоп** to stop starting new requests. Changing
the camera or viewport cancels the request; an already started request can
finish. A fetch does not sweep other views or prefetch other zoom levels.
A request already explicitly started can finish while the app is backgrounded;
a foreground-only lifecycle policy is still a future improvement.

The existing worker uses the HOT endpoint operated by OpenStreetMap France,
an identifying User-Agent, HTTPS, one request in flight and at least 500 ms
between request starts. It keeps downloads in the private supplemental cache
with freshness metadata and stops HTTP after a failed request (including
429); relaunch to retry after resolving the cause. No production files or
previously imported tiles are removed. A second press on a fully cached view
should cause no additional HTTP requests. This is a limited interactive test,
not an offline region downloader or a production tile service. Use it only
within the provider's free/non-profit mobile use, attribution and moderate
traffic conditions: https://www.openstreetmap.fr/usage/ . Verify these terms
before distribution; use a different permitted provider or self-host for
other use cases. Disk pruning and conditional HTTP revalidation remain future
work. The displayed HTTP count is successful downloads / attempted requests
since launch, not the number of pending requests.

Rebuild/install with the usual `cargo apk2 run --target aarch64-linux-android
--lib` (on one line). Pan a short distance to a visible hole, tap Fetch and
keep the view still until the button resets. Check the map and the HTTP
counters. Return to this view without fetching or relaunch in airplane mode
to check reuse of still-fresh tiles. Imported tiles remain separate. Use
`adb logcat -d -s RustStdout RustStderr slint AndroidRuntime` for diagnostics;
share the `[android-a2.2] fetch_end ...` line and any `[slint-cache] HTTP stopped`
error. Do not clear application data or re-import tiles for this test.

## A3: shared mixed geometry

A3 directly includes the desktop `geometry.rs` and `geometry_tiles.rs` from
S3.20; the Android `overlay.rs` only adapts the results to UI image models.
The immutable fixture is exactly `Geometry::stress(initial, 10000)` (10 tracks,
12 polygons, 14 grid lines, 48 grid nodes and 200 waypoints across the whole
fixture). Only a portion fits on the phone at once. It is fixed geographically
at the initial centre; pan around it or tap Reset. These are synthetic data,
not imported tracks. Existing tile storage and network behaviour are unchanged.

The main mode uses LOD, compact 256px transparent geometry tiles, grid nodes
inside the tiles, separate cached waypoint sprites, and S3.19 multi-band
caching. S3.20 block culling and S3.15 basemap composition remain off. The
shared existing cache limit is 128 MiB worst-case tile pixels across all
bands (not a total RAM limit); mobile-specific budgets will be investigated
later. If the tile mode fails, draw the complete geometry in the desktop
full-raster fallback. The Geo button hides the geometry without moving the
camera; it retains the bounded cache. The status shows displayed tile and
waypoint-image counts and the geometry cache pixel memory. Basemap arrivals
alone do not rebuild geometry; unchanged views do no overlay work.

Build/install as before. No re-import of tiles, app-data reset or additional
Android permissions are needed. Check polygons, tracks, nodes and waypoints,
then toggle Geo off/on, pan, pinch both ways, rotate, and background/resume.
Check that Reset returns to the fixed fixture. The log emits `[android-a3]`
fixture and mode/band-change lines; share one screenshot, subjective
smoothness, and any raster fallback or crash. This is a correctness smoke
test, not yet A4's measured mobile benchmark. The existing debug APK may be
slower than an optimized build, especially while making a new zoom band.

## A3.1: real geodata from the desktop

Build the debuggable optimized test APK with the same signing key as A3:

```sh
env CARGO_APK_RELEASE_KEYSTORE="$HOME/.android/debug.keystore" CARGO_APK_RELEASE_KEYSTORE_PASSWORD=android cargo apk2 run --release --target aarch64-linux-android --lib
```

Stop logcat with Ctrl+C. From this directory use the same local `--data` and
`--grid` arguments as the desktop experiment, for example (replace the paths):

```sh
python3 tools/import_geodata.py --data /path/to/tracks --grid /path/to/grid.plt --grid /path/to/grid.wpt
```

Repeat `--data` and `--grid` for multiple inputs. `--data` accepts a file or
non-recursive directory, `--grid` an explicit file. The same formats and
importer as desktop are used (GPX, PLT, WPT, KML/KLM, FIT, TRK, MS). Explicit
grid files take priority over data duplicates. Original files are read-only.
The helper streams a bounded archive via ADB run-as (including Wi-Fi ADB),
stops the app and atomically selects the uploaded dataset. Relaunch the app
from its icon. The preceding imported dataset is removed from private storage
only after the new upload has been selected; map tiles are never touched.
The per-file limit is 256 MiB and the transfer limit is 512 MiB. An interrupted
upload can leave an unselected temporary generation, not a changed selection.

The title shows `Файлы` for imported data, `Тест` for the default synthetic
fixture, or `Ошибка импорта` for invalid data. On error the map stays available
without geometry. Import runs once at startup; large files can delay startup.
The centre and zoom range (13–14) remain unchanged, so choose the previous
S3 test data in this area. Check the `[android-a3.1] dataset=...` log line and
verify the geometry visually. To restore the synthetic fixture and remove the
previous selected imported dataset (only phone copies):

```sh
python3 tools/import_geodata.py --stress
```

Relaunch from the icon again. This is a development transfer helper, not a
production Android file picker. It requires the existing debuggable test APK;
there are no additional Android permissions or dependencies.

## A4: measured Android replays

Use the optimized, debug-signed APK as in A3.1. The two test buttons replay
240 camera updates on the fixed test centre at the current viewport/DPI.
**Тест** uses the desktop small pan/zoom path around zoom 13.25 (within XYZ 13)
with a fresh warmed geometry cache if Geo is on. **Зум-тест** runs a centered
13–14–13 excursion with a fresh cold geometry cache, including initial scene
construction. The mobile amplitude is intentionally smaller than desktop's
13–14.25. Existing interactive cache entries are discarded for a reproducible
geometry test, never files on disk. Keep the device in the same orientation
and foreground for all runs. The original camera is restored on completion.

The union of required basemap tiles is prepared locally before timing. If a
view has missing tiles, the test stops and navigates to a view with gaps; use
**Загрузить** explicitly, then retry. No automatic HTTP requests are made by
the replay. Rotate or press Cancel to abort. A detected rendering teardown or
long gap between timer callbacks also cancels a measured run.

Test with Geo off (standard), Geo on (standard), Geo on (wide). Share only
`[perf] android-summary` for each. Counts of geometry pixel bytes exclude
GPU textures, scene allocations and other process memory. `warm_ms` is
outside the measured interval; `total_*` times include overlay preparation,
map model updates and status properties, not GPU rendering. If supported,
Slint's rendering notifier counts completed rendering callbacks and intervals,
not actual display presentation. If unavailable, `rendered_fps=na`; camera
updates/s are not a substitute. The last update may still be awaiting redraw
when measurement finishes, as on desktop. No redraw is forced for the probe.


## A4.1: mobile geometry cache target

The new **Кеш 128 / Кеш 64** button on the existing test row selects the
original A4 policy (default) or an additional 64 MiB soft target on actual
cached, compact RGBA image bytes. Switching resets the in-memory geometry
cache only. Both replay modes use the selected policy and start with fresh
geometry cache state as in A4. Compare the two **Зум-тест** runs with Geo on,
identical orientation and map viewport, preferably repeated if results vary.
No APK data deletion or file import is required.

The shared entry cap, LOD, tile size, resolution and band tolerance remain
unchanged. In 64 mode, after tile construction, oldest inactive bands are
removed until the sum of active and retained pixel bytes is within target,
or there are no inactive bands left. The active band is protected in full,
including offscreen tiles and warm replay coverage. Thus the 64 MiB target
is soft, may be exceeded by the active band, and does not limit transient
allocations, GPU textures, scene memory or total process RAM. The desktop
uses the original policy unless explicitly configured otherwise.

The compact summary adds `line_cache_target_mib`, `line_budget_evictions`
(additional whole-band evictions caused by the soft target, not the original
entry/scene limits), and `line_over_target_updates` (post-trim measured tile
frames exceeding the selected target). Compare peak_line_cache_mib,
band_reuses, line_builds, cpu_over_16ms, and frame_interval_max_ms. This
experiment deliberately does not move rasterization to another thread.


## A4.2: optional reduced static geometry sampling density

The new **HD / 2.5×** button on the existing test row toggles the static
geometry tile sampling density. HD (default) is exactly the A4.1 density.
2.5× caps the reference input DPI at 2.5 before the unchanged zoom-band
oversampling factor of 2^0.25. For a display DPI of 3.5 this changes the
reference raster DPI from about 4.162 to 2.973; for display DPI <= 2.5 it
has no effect. It does not change the actual display DPI, map scale,
logical line/symbol sizes at the reference zoom, map tile images, native
waypoint images, or the track LOD scale (which still uses full density).
The 256-pixel geometry tile grid is coarser in world space; the GPU scales
these images to the original viewport. Some loss of edge detail or changes
in filtering at tile seams are possible. Full raster fallback is unchanged.

Changing either cache policy resets the RAM geometry cache only. Keep the
budget on 128 for this comparison. With Geo on and the same orientation,
run **Зум-тест** once in HD and once in 2.5×. Compare the summary, including
`line_dpi_cap` (off or 2.50), `line_peak_raster_dpi` (actual maximum among
measured tile updates, zero if none), peak_line_cache_mib, line_builds,
CPU and frame interval peaks. Also compare fine track outlines and grid
nodes visually, at both ends of the zoom range. No disk files or map cache
are changed. This experiment reduces work but still builds synchronously;
it does not guarantee a maximum UI latency. Desktop defaults are unchanged.

## A4.3: experimental background geometry cache

2.5x is now the initial geometry density; HD remains selectable. The new
**Синхр / Фон** button toggles synchronous (initial) and background geometry.
With Geo on, cache 128 and density 2.5x, compare **Зум-тест** in both modes
in the same orientation. The ordinary **Тест** deliberately continues to
use synchronous prewarming and rendering in either mode, so the existing
warm-cache baseline is preserved. Interactive navigation uses the selected
mode. Switching policy resets only RAM geometry caches, not map files.

A single worker owns a cache of shared premultiplied pixel buffers, using
exactly the same scene preparation, LOD, tile placement, cropping and cache
policy as the synchronous cache. It never creates Slint Images. The UI
thread converts shared buffers to Images and reuses them by identity. No
more than one raster job is submitted at a time; when it completes the
next request uses the latest camera, not a backlog of intermediate views.
A policy reset invalidates the old generation; the running job is allowed
to finish but its result cannot enter the new generation.

During a miss the previous completed band is reprojected to the actual
camera using its own world lattice. Some tiles may be absent on a newly
visited area, and a previous band may temporarily be blurred or have a
slightly different stroke width. No old screen coordinates are reused.
The cold replay starts without a displayed snapshot. A failed worker job
is reported and uses the existing full-raster fallback. The last displayed
snapshot and one completed-but-not-yet-consumed result can retain pixel
buffers beyond the worker cache's reported budget. GPU resources, scratch
allocations, original geodata and snapshots are not process RAM accounting.

Summary: `line_background`, `line_waiting_updates` (no complete accepting
band), `line_preview_updates` (old reference band), `line_incomplete_updates`
(some requested tile IDs not known, including empty-start cases),
`line_no_snapshot_updates` (no usable snapshot), `line_jobs_done`,
`line_worker_ms` (sum of completed job durations), `line_waiting_final`,
`line_job_pending_final`, `line_max_wait_streak`. The build/eviction counts
and peak cache bytes in async mode describe completed jobs received during
the measured interval, not work still in flight. `incomplete_updates`
continues to mean missing map tiles. Compare the FPS and CPU/interval peaks
alongside coverage metrics, not FPS alone. Check that the geometry settles
and aligns with the map after each gesture. If the experiment misbehaves,
switch to Синхр; there is no need to uninstall or reimport data.


## A4.4: accepted Android defaults and idle overlay

The initial Android settings are now **Фон**, **2.5x**, **Кеш 128**.
The synchronous mode, HD density and 64 MiB soft target remain selectable.
The ordinary warm **Тест** still uses synchronous preparation/rendering as
an experimental baseline, and **Зум-тест** uses the selected mode.

When interactive navigation stops and the background facade has no
outstanding job or unconsumed result, the unchanged overlay skips per-tick
row preparation. The 16 ms UI timer and map cache polling are unchanged;
while a geometry job is outstanding, its result is still polled even if
the camera stops. Viewport, camera, visibility and policy changes still
trigger updates. This is not a measured battery-life improvement.

After a fresh launch check the default labels, pan/zoom and let the view
settle; the pending ellipsis should disappear. Switch Geo off/on, rotate,
and toggle Synch/Background to verify that results are still delivered.
Repeat the background zoom replay once; compare with A4.3. No new fields,
assets, dependencies or file migrations are needed. Desktop rendering and
cache defaults are unchanged.

## D2.3b: shared XYZ camera

Android now uses the same `foxy-core::map::xyz` camera as the desktop
prototype via the existing map facade. Gesture handling, zoom limits,
background geometry, caches, data paths and application ID are unchanged.
The new local Cargo dependency is Android-only. Rebuild with the existing
release signing command; no data import or cache migration is required.
