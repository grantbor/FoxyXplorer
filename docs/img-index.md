# Experimental IMG search-index sidecar (format 1)

The `garminimg` example `index` now automatically reads or creates a disposable
`<map.img>.idx` next to the read-only source map. FoxyXplorer also
prepares this cache automatically for the configured regional IMG. All geometry
matching from stage 3.3 is unchanged. The entries
represent name associations, not guaranteed unique real-world objects. Keep
all their bounds and anchors for future geographic grouping and ranking.

## Utility

From `garminimg`, build with `cargo build --release --locked --example index`.

- `index --liza-codes map.img "query"`: load a matching cache or build and save.
- `index --rebuild --liza-codes map.img "query"`: ignore the existing cache.
- `index --verify-cache --liza-codes map.img "query"`: force a rebuild, save,
  reload and compare all names (including normalized text), entries, section
  names and build statistics. Peak memory can include two complete indexes.
- `index --no-cache --liza-codes map.img "query"`: original uncached benchmark;
  no source hashing or cache reads/writes. Prefer for comparing algorithms.

Use the same construction flags on consecutive runs. Changing even an
otherwise inactive flag invalidates the cache. Display filters do not affect
its identity. The timings printed by the cached statistics are from the
original build, not the current load. Source fingerprint, cache load and
cache save time are reported separately.

## Search classification (stage 6)

`index::classification` derives a broad category and a finer object class
from the existing entry's geometry kind, Garmin type code and map family.
It does not change rendering, geometry, normalization, construction options,
format version, or cache contents. A category is not a unique object ID or
permission to merge records. All entries remain searchable, including unknown
codes and background labels. The class and category IDs are language-neutral;
localization will belong to the application.

The standard profile is a best-effort interpretation of classic Garmin codes.
The settlement convention reuses the Foxy Search helper; additional code
meanings were checked against the classic cGPSmapper type tables and the
embedded LIZAALER.TYP of the Novosibirsk LizaAlert sample (FID 777, PID 1).
Other TYP authors can repurpose standard as well as extended codes. No general
TYP description classifier is implemented. The caller must pass the known
family: the application already has map recognition via `Map::index_options()`;
the example uses the existing `--liza-codes` construction flag. In particular,
this flag must not be added to unrelated maps merely for search classification.

- `index --liza-codes --type-stats map.img`: count classes across all retained
  associations and list the 20 most common unknown geometry-kind/code pairs.
- `index --liza-codes map.img "query"`: show classification of all query matches,
  including the class on each displayed result (default: first 20).
- `index --liza-codes --category water map.img "query"`: preview only water
  results. Category IDs: settlement, road, water, transport, nature,
  infrastructure, services, poi, address, other. Geometry filters may be combined
  with the category filter. The total and category breakdown always count all
  matches before filters; `After display filters` counts the filtered matches.

Type statistics are optional, calculated after loading the index, and are
not serialized. Use existing construction flags to reuse the existing cache
unchanged.

## Reversible settlement grouping (stage 7.1)

The `index::grouping` API groups query matches, not the stored index. It keeps
all filtered matching entry IDs and a representative entry and union bounds for each
result. IDs are local to the loaded index, not stable across rebuilds. In
stage-7.1 compatibility mode (`group_settlements`), only the exact `Settlement` class is grouped; neighbourhoods, watercourses and
other classes are left alone. Names must match after existing normalization.
Exactly coincident point labels can share an anchor; distinct point anchors
are never merged by distance. Polygon rectangles are connected by overlap or
a shared side of positive length, including across TREs and levels. A component
is assigned to a single point anchor only if that anchor lies within or within
eight Garmin units on both axes of a member rectangle. Multiple candidate
anchors leave all the component's polygons separate. Unanchored connected
components can form their own results. Degenerate/oversized rectangles and
components exceeding 32768 Garmin units in either dimension stay separate.
The point label is preferred to a polygon boundary vertex as representative.
Longitude bounds are kept continuous across the antimeridian.

This is a deliberately reversible display heuristic, not a reconstruction
of polygon geometry or a guarantee of geographic identity. Rectangle overlap
can overgroup actual shapes; disconnected fragments and displaced label
points may remain separate. Name buckets exceeding 512 associations are left
unchanged. Queries with more than 100000 filtered associations fall back to
ungrouped display rather than grouping a truncated subset. Every member is
preserved, and original counts precede grouping.

- `index --liza-codes --category settlement --limit 100 map.img "query"`:
  group settlements after display filters; show up to 100 groups.
- `--members`: expand the original records of displayed multi-entry groups.
- `--ungrouped`: show individual records for comparison.
- `--limit N`: maximum displayed results, 1..1000 (default 20).

Geometry filters are applied before grouping, so use the category filter
without `--polygons-only` to include point anchors. Neither the file format,
construction flags nor index contents change.

## Reversible grouping of other objects (stage 7.2, on top of 7.3)

`index::grouping::group_matches` is the default display grouping API and
reuses the unchanged settlement policy. It buckets matches by normalized
full name and semantic class, never by substring alone. Additional grouping
is explicitly restricted by class and geometry:

- Named neighbourhood, waterbody, wetland, forest, park and locality
  polygons use the same rectangle/anchor rules as settlements. Airports have
  the specialized policy below (stage 7.2.1). Different
  point anchors are never merged. Terrain polygons also require equal type
  code and do not absorb point features.
- Watercourse lines and polygons may join on touching/intersecting member
  bounds (polygon pairs still require overlap or a shared side, not just a
  corner). Point watercourse features remain separate. Roads, trails,
  railways, pipelines and power lines can group line records only. Road and
  watercourse codes may differ within the same class; trails, railways,
  pipelines and power lines require equal codes (e.g. active/abandoned railway
  are not conflated). Other shapes in these classes remain separate.
- For disjoint line rectangles use a local metric approximation corrected for
  latitude and longitude wrap. Short gaps: watercourses <=100 m, railways
  <=20 m, other eligible line classes <=12 m. Components must be mutual
  nearest candidates; an alternative within max(5 m, 10% of the best gap)
  prevents the link. At most eight rounds of short links are performed.
- Only watercourses may bridge a longer gap (100..750 m), and only when
  each component has exactly one candidate within 750 m and at least one
  component already contains two or more line records. One non-chaining
  pass after short links. These are proximity heuristics, not evidence that
  a connection actually exists. Even same-name nearby streams can be distinct.
  The collector in the Cherbuzy example is not absorbed or required as a
  displayed match; the watercourse group is a separate reversible result.
- Railway stations, metro stations and standard transit stops group point
  records only when name, type code and coordinates all agree. LizaAlert bus
  stops use the specialized policy below (stage 7.2.1). Entrances, bridges,
  culverts, house numbers, generic POI and unknown/unsupported classes remain
  individual records. Buildings do too, except for contextual airport groups.

For these general policies only member rectangles, not the group's union
rectangle, are used for candidate links. All groups retain their original entry IDs, actual member
bounds and a representative. Representative selection prefers points, then
precision/level; among equally precise nonpoints, lines precede polygon
vertices, and larger line span or polygon area wins. Union bounds are for
presentation, not a reconstruction of actual geometry. Existing 512-entry
bucket and 32768-unit span limits apply. If a bucket exceeds 8192 candidate
line gaps, all gap links for it are disabled (contact-only grouping); there
is no truncated candidate list. Over 100000 filtered entries use the existing
ungrouped fallback. Uncertain connections can remain separate; conversely,
rectangle overlap can group separate original shapes. These are display
heuristics only and must not be used as evidence of connectivity in routing.

The CLI reports eligible non-settlement associations and groups, counts of
short/long gap links, and limit/ambiguity diagnostics. Gap link counts precede
final component checks. `--settlement-grouping-only` reproduces stage 7.1
with stage 7.3 ranking. `--ungrouped` still disables all grouping; `--members`
expands original records; the output limit still applies after ranking.
No format/version/flags changes or index rebuilds. The same ranking code
considers each group member independently.

## Transport display objects (stage 7.2.1)

The classic point code `0x2f04` is Airport, not generic Transport. The
embedded LIZAALER.TYP defines both `0x11606` and `0x11607` (also `0x2f08`)
as stops; a LizaAlert same-name stop can now include both road sides and
representations from different zoom levels. The maximum pairwise separation
is 120 m (local latitude-corrected approximation); no transitive proximity
chain may grow beyond it. The deterministic greedy pass requires a unique
compatible cluster; ambiguous points remain separate. The finest original
label is preferred. This is intentionally not an assumption that all stops
within 120 m are the same, and no separate station/metro/entrance classes are
absorbed. Full normalized names must still match, including punctuation and
suffixes such as `+`. No alias rewriting is performed.

For airports, connected same-name airport-territory polygons (`0x07`) form
primary cores using the existing area rule. An airport point can attach if
within 200 m of an original polygon rectangle and exactly one core qualifies.
Dedicated airport geometry (runway/taxiway) may attach if its whole rectangle
fits within that territory's union envelope plus 200 m and it is also within
200 m of an original member rectangle. On LizaAlert maps the same contextual
rule applies to `0x04` restricted-area polygons and `0x10f12` fence lines; a
same-name building (`0x13`) must fit inside the envelope and intersect an
original member rectangle (no margin). LIZAALER.TYP directly confirms these
three infrastructure meanings; they remain Infrastructure/Building in the
raw classification, never globally recoded as Airport. No generic nearby
features or differently named facilities are absorbed. New attachments never
become evidence for further attachments. Multiple eligible cores leave the
candidate separate. The representative is the finest original airport point,
or a primary airport polygon if no label was attached. Unassigned airport
points may form same-name clusters of diameter at most 250 m. A standard
runway polygon may be a fallback core for airport-only entries if no territory
polygon exists; generic infrastructure needs a true territory polygon. Without
any usable airport polygon, ancillary infrastructure and lines stay separate.

All rules are reversible query-time heuristics, not true geometry or verified
real-world identity. Bounding rectangles can overlap without their actual
polygons touching. Existing bucket and span guards remain. The `Transport
grouping` diagnostic counts raw LizaAlert stop entries/groups, all same-name
airport candidates (including rejected infrastructure), displayed groups with
an airport representative, attached infrastructure, and ambiguous assignments.
Counts of all raw classes are still printed before grouping. For compatibility
with the diagnostic CLI, geometry and category filters still act on raw
entries BEFORE grouping: `--category transport` excludes raw infrastructure
members; to see the complete composite airport use the unfiltered query and
`--members`. A future GUI should use the result's representative category
when filtering complete groups. Ranking continues to consider all supplied
members, and all member classes and coordinates remain available for expansion.
No builder, file format, version or cache flag change is needed.

## Query ranking (stage 7.3, on top of 7.1)

`index::ranking::Ranker` orders complete groups or individual entries at
query time, using the existing name normalization (case and Cyrillic e/yo).
Order is exact normalized name, prefix, then substring. Within each text
match class, results whose point or at least one member rectangle intersects
the viewport come first. Then order by spherical distance from the given
center to the closest member rectangle (point position for point records),
then by distance to the representative anchor, and finally by original
entry ID for deterministic ties. Rectangle distances and visibility are
approximations of the original object geometry; empty space inside one
member rectangle may count as visible, but empty space between member
rectangles does not. A distance of zero does not prove that the center is
on the object. No geographic cutoff or category preference is imposed.

- `--center LAT LON`: explicit center in decimal degrees, no viewport
  preference unless a viewport is also supplied.
- `--viewport SOUTH WEST NORTH EAST`: visible geographic rectangle in
  decimal degrees. West > east crosses the antimeridian. Use its midpoint
  if no explicit center was passed; the application can pass its actual
  projected screen center separately.
- `--unranked`: original index order, incompatible with geographic flags.
- Without geographic flags, ranking uses text match and original ID only.
- `--ungrouped` still ranks individual records unless `--unranked` is set.

Example: `index --liza-codes --category settlement --center 51.908 82.392
--viewport 51.88 82.35 51.94 82.45 map.img "ельцовка"` (one command).
The limit is applied after ranking, never before. For broad queries beyond
the grouping budget, the utility falls back to ranking all filtered raw
matches with a bounded top-K heap (a second scan, O(K) heap storage).
The normal grouping path ranks all groups in memory. All category totals
and original membership are preserved. No new cache version or construction
flags; stage 7.2 grouping uses the same ranking API.

## Application integration

After a configured IMG is opened successfully, a separate blocking worker
checks the sidecar and loads or builds the index. It does not acquire the
renderer's lock. The current basemap is not relevant: the same index remains
available when switching to OSM or a kit map. The LizaAlert compatibility flag
uses the renderer's existing recognition of that map family, including the
specifically recognized stripped copy. A cache constructed with different
flags will be rebuilt. No new setting or search UI is introduced at this stage.

The status bar shows preparation or an index-only error without making the
basemap unavailable. An unwritable sidecar leaves a usable in-memory index
and a warning; the next application startup will try the cache again. A failed
index can also be retried by applying settings, even if the configured IMG
path has not changed. The `--perf` report shows the current job or whether the
index was loaded, built and saved, or kept in memory, the dictionary and entry
counts, the retained index heap estimate, and fingerprint, load/build, save
and total times. It excludes paths and error details. Detailed errors are
written to stderr where available. These are current-index metrics, not
interval statistics or the entire application's RSS.

Changing or clearing the configured path or exiting signals cancellation and
discards the old index. The old worker owns its slot until completion, so rapid
map replacement cannot start two concurrent index builds. Cancellation is
cooperative between read chunks, feature records, geometry matching groups
and cache records, not an interruption of individual OS I/O operations or sorts.
Only completed indexes can be published or installed. A temporary file can
remain if the application process is forcibly terminated during a write.
The on-disk format and builder revision have not changed. Do not edit or
replace the source IMG externally while it is open; reconnect it or restart.
There is no priority guarantee between index preparation and rendering, and
no new memory limit beyond the prototype limits yet. Both need real app-level
measurement before release, particularly on large maps.

## Layout

All integer fields are little-endian. No Rust struct layout is written to disk.

- 48-byte header: magic `FOXYIDX\0` (8 bytes), format version (u32), builder
  revision (u32), construction options bitset (u32), source size (u64), FNV-1a
  64-bit hash of the complete source file (u64), counts of sections, names and
  entries (u32 each). Option bits 0..4: inter-level deduplication, line merge,
  generalized lines, polygon merge, LizaAlert water-code compatibility.
- Build statistics, including raw counts, subdivision count, per-level counts
  and deduplication/merge counters. See `write_statistics` in `index/cache.rs`
  for field order; times are u64 nanoseconds.
- TRE section names and original display names in numeric ID order, each as a
  u32 byte length followed by UTF-8 bytes. Normalized names are regenerated on
  load using the same builder normalization, saving a second dictionary on disk.
- 40-byte entries in search order: u32 name ID, u32 TRE ID, i32 anchor
  longitude, i32 anchor latitude, four i32 bounds (west, south, east, north),
  u32 Garmin type code, u8 kind (0 point, 1 indexed point, 2 line, 3 polygon),
  u8 level, u8 precision bits, u8 reserved zero. Coordinates are Garmin units;
  continuous longitude bounds may cross the canonical longitude range.
- Final u64 FNV-1a hash of all preceding cache bytes.

The two FNV-1a checksums are for accidental corruption and cache identity, not
cryptographic authentication. A full-source fingerprint detects ordinary edits
including same-length changes. Paths and modification times are not cache keys,
so a byte-identical map/cache pair can be copied to another directory or machine.
The source is opened once and rehashed before saving; do not modify maps in
place while reading them (the reader is not a filesystem snapshot).

The loader checks file size (at most 1 GiB), format and builder versions,
options, source identity, counts, UTF-8, coordinates, references and checksum.
Existing prototype limits apply: 16 million entries, 4 million names, 256 MiB
combined original and normalized text. A failure to load triggers a rebuild.
The file is streamed through bounded buffers rather than read in one large
allocation. The in-memory index is still loaded in full.

A save writes a uniquely named temporary file in the same directory, flushes
and syncs it, closes the file, then renames over the old cache. If this fails,
the previous cache remains and the utility can search its in-memory index.
There is no fallback cache directory yet. Normal failures remove the temporary
file; a killed process may leave one behind, which will not be used for loading.
No guarantee of directory durability after a power outage is needed for this
rebuildable cache.

Increase the format version for incompatible layout changes and the builder
revision for changes to matching, normalization or generated index content.
Old versions need not be migrated: delete and rebuild the cache instead.

## Toolbar search (stage 8.1/8.2, initial result presentation and navigation)

The global search field occupies the toolbar gap after Delete all selected
objects and before Load session. The existing buttons retain their order.
Narrow windows still use the horizontal toolbar scrollable. The result list
is an interactive Iced overlay anchored to the input's measured layout, not
an additional row that shrinks the map. All new labels have RU/EN translations.

The first implementation searches only the configured IMG, even on another
basemap. A live index is shared through `Arc<Ready>`, never cloned. Search
uses a 150 ms debounce, a two-character minimum, and a single independent
blocking worker. Edits and map replacement invalidate revision-tagged
results and request cooperative cancellation; an obsolete worker retains
its slot until completion. The grouping and ranking library phases may
finish before observing cancellation. The current IMG index generation is
checked before using entry IDs. The future source priority reserves the
highest tier for session waypoints/tracks, ahead of map/reference results.

The viewport and center are captured from the map canvas when the query
starts. Results are ordered by the existing ranker, then limited to the
best 100. Over 100000 matching associations, grouping is skipped and all
matches are considered by the bounded top-entry ranker. Both truncation and
skipped grouping are indicated. Each result shows source, class, approximate
rectangle distance and visibility. Multi-entry groups can be expanded and
all member coordinates can be selected. Category filtering and automatic
re-ranking of the same query after map movement are deferred.

A click (or Enter for the first result) closes the popup, centers on the
representative or chosen member at the current scale and shows a temporary
crosshair. It does not activate the IMG, change session objects or add a
waypoint. The crosshair marks an indexed coordinate, not the full shape;
automatic fitting/highlighting of shape extents is deferred. Escape closes
without navigation; an outside click dismisses without editing the map.
Search input owns all keyboard shortcuts while focused. Navigation is
unavailable during active drawing/dragging, in compact mode or in dialogs.
The cache format and builder revision remain unchanged.

## Toolbar refinements and long-object grouping (stage 8.1.1)

The toolbar input is no longer fill-width: 340 logical px on wide windows,
210 px on narrow ones. It shares the sidebar search's 12 px text, 28 px
height and 22 px trailing circular clear button. Clearing the query keeps
keyboard ownership, invalidates the search revision and requests cancellation
of obsolete work. The popup retains its previous 480 px maximum width.

Search-time grouping, not the index builder or disk format, now distinguishes
long paths from compact objects. Watercourses and waterbodies can span up to
45 degrees per axis, and linear road/rail/trail/pipeline/power classes up to
11.25 degrees. The existing compact settlement/airport policies stay at 32768
Garmin units (about 0.703 degrees). A latitude sweep excludes geographically
remote pairs before the usual cyclic-longitude tests. Large path/water buckets
allow up to 16384 entries, instead of 512, with a 1 million pair-check budget
and the existing gap-candidate limit. Exceeding the pair budget preserves
individual entries for that bucket rather than publishing an incomplete graph.
Roads use mutual unambiguous short gaps up to 30 m; a longer gap up to 100 m
requires two already connected line chains and a unique candidate on both
sides. There is only one round of long gap links. Other distance rules remain.

In the LizaAlert family, TYP polygon codes 0x3c and 0x3f are generic water
areas, not intrinsically rivers or lakes. Same-name connected watercourse
lines and these polygons can now share a group. A watercourse member supplies
the representative when present. Generic 0x650d water labels may attach to
exactly one shape group within 30 m of an original member rectangle. A separate
waterbody, a same-name village, or an unrelated label remains a separate result.
Restricted-area polygons (0x04) use the ordinary area contact rule; same-name
0x640b bunker points inside exactly one such group may be shown as members,
without becoming the representative or linking two territories. Airport
attachments take precedence. Same-code/same-kind general infrastructure
lines and polygons now group on contact; the LizaAlert embankment line codes
0x10107 and 0x10108 are classified as infrastructure. Houses, address points,
bridges and culverts are not automatically absorbed into roads or rivers.
All original member IDs remain accessible; this is a bounding-rectangle
heuristic, not topology or proof of identity. The console reports contextual
attachments and pair-limit fallbacks in `Context grouping`.

Regression fixtures use the independently decoded finest-level rectangles
from the supplied Novosibirsk 21.09.2026 IMG: the two large watercourse examples
and the named restricted area. These fixtures are raw geometry associations,
not the output of the stage-4 cache builder. Existing .img.idx files remain
valid and no new dependency is required.

## Single objects versus collections (stage 8.1.3)

The GUI shows a consolidated settlement, river, forest, park, airport,
road or stop as a single result: no internal-part count or disclosure
button. All member IDs are still retained for geographic ranking and the
console `--members` diagnostic. A click on a single object retains the
existing representative-anchor navigation and current map scale.

A true collection is a list of independent objects. A multi-culvert
collection is formed after ordinary consolidation only when the matching
culverts have the same normalized name as a watercourse result, and each
is within 80 m of at least one original non-point rectangle of exactly one
same-name river. A single culvert, an ambiguous assignment, or a culvert
without a matching river stays separate. Never merge culverts into the
river itself or infer affiliation solely from its aggregate rectangle.
The per-name pair budget is enforced before grouping. `Culvert collections`
reports collection/structure counts, ambiguous assignments and limits.
These are approximate geometry associations, not a proof of hydrology.
Collections are expandable in the GUI; clicking their heading or pressing
Enter on a first-result collection toggles its contents without navigation.
Each member is independently selectable and ordered by the usual rank key.
For diagnostic runs, supply the unfiltered query: current CLI filters
operate before grouping and can remove the watercourse context.

Forest and park components now use the same large-name and 11.25-degree
span limits as roads. Forest polygons may also bridge mutually unambiguous
short rectangle gaps up to 30 m; other area classes keep their contact
rules. `Area grouping` reports these links separately. The actual supplied
map has 1714 raw same-name Karakan forest polygons; the 726 finest-level
rectangles form one object with the new short-gap rule (one ~4.8 m link).
The LizaAlert national park codes polygon 0x16 and line 0x10f1f are joined
contextually and the same-name reservation label 0x6612 may attach to a
unique connected shape group. The line class is now Park, as confirmed by
LIZAALER.TYP. The park and forest names are different, so they remain
separate results. The new regression fixtures use original raw rectangles,
not a copy of the user's cached index.

Toolbar placement: fixed gap after Delete all, then the existing compact
input, then the restored flexible spacer before Load session on wide
windows. Narrow windows retain a fixed gap and horizontal scrolling.
No on-disk index change, no new dependencies, no renderer changes.


## Settlement LOD labels and search-result presentation (stage 8.1.4)

The independently decoded Krivodanovka records from 81390005.TRE contain
five same-code settlement points at different levels (18, 19, 21, 22 and 24
bits) and 38 area fragments. The old exact-coordinate anchor rule treated
rounded lower-detail labels as separate settlements, so a connected polygon
component with several such labels became ambiguous and was split into
singletons. The finest 27 polygon rectangles also form a connected area.

The ordinary search now coalesces settlement anchors before assigning area
components. A shifted label must have the same normalized name, type code
and section, and a uniquely compatible finer point from another level.
Distance in cyclic integer coordinates must not exceed one quantization
step of the coarser label, capped at 128 units. Coarse members never serve
as intermediate bridges. Two distinct equally precise labels still remain
separate. If more than one finer anchor could explain a coarse point, the
point is not absorbed; existing ambiguous polygon handling is retained.
The CLI `Settlement labels` line reports these attachments and ambiguity
and pair-budget fallbacks. `--settlement-grouping-only` retains the historical
compact settlement rule for comparison; ordinary search uses the new rule.
The regression fixture includes all 43 independently decoded raw records,
not the user's saved index.

Ordinary connected geographic groups no longer have class-specific regional
span ceilings (0.7, 11.25 and 45 degrees). The extent can cover a whole
longitude revolution. Wider cyclic bounds are calculated from the complement
of the largest uncovered longitude gap, keeping all member rectangles in
scope at the antimeridian. The compact airport association guard and the
historical 7.1 comparison mode are deliberately retained. General buckets
still have a 16384-entry, 1 million pair-check budget and the existing gap
rules; stop and airport association keep their own budgets. Contact is
still only rectangle-based evidence, not proof of actual geometric identity.

The result scrollable is keyed by the search revision, so editing the query
or changing the IMG invalidates the previous scroll offset. Opening or
closing a collection in the current revision preserves the scroll state.
IMG is no longer repeated on every row; the semantic class remains text and
is also represented by a theme-aware Lucide icon. A collection heading has
one full-width clickable surface and a circle-chevron on its right edge;
its direction changes with expansion. Member rows have matching icons.
Other sources retain their source labels when added. No new dependencies,
cache rebuild, or change to the map renderer is needed.

## Navigation targets, stop aliases and named roads (stage 8.1.7)

Search-time dash folding treats a hyphen, typographic dash or a space
between words as equivalent, with or without surrounding whitespace. The
same folding is used for text ranking. Persistent names and normalization
are unchanged; this is not fuzzy spelling correction. Ordinary grouping
still requires matching normalized names, not merely folded search keys.

For the confirmed LizaAlert stop codes only, trailing '+' and '*' markers
are ignored when bucketing stops, not when storing their original names.
Their actual meaning has not been established. A group prefers an original
label without these suffixes, when present. Its maximum pairwise platform
separation is now 300 m; proximity chains cannot extend beyond that diameter.
Navigation uses the midpoint of the highest-precision platform positions,
not the arbitrary representative selected for the label. The eight stop
records from the Lower Eltsovka diagnostic have a maximum separation of
about 232 m and a finest-label midpoint near 54.889144, 83.075362.
This is a grouping heuristic, not evidence that all same-name stops within
300 m are operationally identical. All records remain available.

Ordinary street joining retains the 30 m short and 100 m guarded long-gap
rules. Explicitly named routes containing spaced destination separators
(e.g. A -- B -- C) can join unambiguous mutual-nearest components across
rectangle gaps up to 1500 m. Each side must have multiple line records or
at least one member with a 100 m bounding-box diagonal. The number of
rounds and candidate/pair budgets are bounded. The four aggregate road
bounds from the Eltsovka diagnostic form a single group under this policy;
this fixture does not include the individual saved member rectangles.
These inferred joins do not invent connecting road geometry.

The toolbar's manually managed overlay now replaces the entire popup widget
tree on a changed search revision, preserving the text input's widget state.
It no longer relies solely on keyed_column reconciliation. Expansion within
one revision preserves the scrollable state.

The ranker continues to use member rectangles for fast approximate candidate
ordering. The GUI displays a different quantity: the distance to the
navigation target (labelled 'to anchor' for linear/polygon results), and
marks it in view only if that point is within the captured viewport. Local
navigation chooses the closest retained anchor of the representative's
geometry kind; settlement/airport point representatives retain their label
position. The distance is not the distance to the original curve. The
reference centre is captured when the query runs, as before. Ordinary
selection keeps scale and shows a temporary marker. A separate fit button
fits the continuous bounding rectangle of an indexed single object with
line or polygon members, without switching the basemap. Collection headers
still expand; their individual rows navigate independently.

Precise closest-point navigation and shape highlighting remain future work.
The decoder can read original vertices, but the current 40-byte Entry has
only one representative section, coordinate and bounds. A line assembled
across subdivisions/sections has lost its full source provenance. A precise
lookup must retain or recover the original record locations, validate the
map identity, and load only the geometry needed, preferably off the UI
thread. It must not infer curves or interpolate gaps from bounding boxes.
No persistent format change, index rebuild, or new dependency is required
for this intermediate step.

### On-demand geometry recovery (CLI experiment only)

Stage 8.2.1 restores immediate anchor navigation and bounding-box Fit in
the toolbar, retaining the stage 8.1.8 row controls and scroll gutter.
Neither action opens or scans the IMG, and no shape overlay is drawn.
The ordinary temporary search marker remains. The recovery experiment is
available through the `search_geometry` example, not through the GUI.
The existing version-1 index and sidecar remain compatible.

The decision follows the regional-map trial: recovering the selected Inya
river group (250 index members) took 0.978 s for decoding and replay alone,
plus 0.061 s for the final source check, and returned 334 parts with 16,190
vertices. The GUI overlay showed overlapping linework and internal polygon
seams. Simply dropping all coarser LODs can discard areas not covered by the
finest records. A future implementation should retain source record locations
through index construction and joins, read selected geometry directly, and
resolve line overlap and polygon union before enabling highlighting again.

The experimental reader uses the compact version-1 index. The CLI loads it
against the source fingerprint and checks the source again after decoding. For lines, the reader
visits all TRE sections with the requested levels (merged lines may span
sections). Polygon candidates are section-local. Only exact selected display
names, geometry kinds, codes and LODs are retained. The original same-level
join algorithms are replayed; surviving records are matched by the full
index signature, including representative, section and envelope. Original
line pieces are returned independently, including when a previously assembled
line had a small approximate join. Polygon seam unions are replayed. A
missing or ambiguous signature or budget exhaustion fails the request, rather
than inventing a curve. This is reconstruction, not stored provenance; equal
signatures cannot in general prove feature identity.

Budgets: 100,000 candidate associations, 2,000,000 candidate vertices and
300,000 returned vertices. No new sidecar or dependency. This can involve a
large scan, especially for lines on a regional map; it is deliberately not
performed per keystroke. The library reader accepts a cancellation flag.
The experiment calculates the closest point on the recovered Web Mercator
segments (and inside polygon rings), not on a bounding rectangle. The GUI
continues to use retained anchors and indexed bounds. Measure using e.g.:

```
cargo run --release --locked --example search_geometry -- --liza-codes --category water map.img "Иня" 54.888521 83.065862
```
