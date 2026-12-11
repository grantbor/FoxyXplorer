# FoxyXplorer shared services (D4.1a)

`online_tiles` is the production online map HTTP/cache implementation extracted
from the Iced application. It has no dependency on either GUI toolkit.

- `BasemapSource` preserves the existing layer IDs, menu order, URLs, zoom
  limits, request budgets and disk paths (`osm`, `otm`, `s2`, `esri`).
- `load_http_tile` validates and decodes PNG/JPEG, handles the existing HTTP
  metadata sidecars (`.http-meta` / `.otm-meta`), revalidation, atomic writes
  and permitted stale fallback. Results contain shared RGBA pixels and the
  deadline for later reuse, not a GUI image. It can write/delete the supplied
  cache file and sidecar, so do not pass a read-only reference cache here.
- `OtmPause` retains the provider-wide concurrency budget and cooldown; the
  caller must keep the same instance across source changes and pass it for
  OpenTopoMap requests.
- `cleanup_if_needed` takes an explicit cache root and existing cache settings.
  It only sweeps the four online source subtrees, not DEM or user data.
- `client(version)` preserves the production user agent and timeouts. The
  application owns the Tokio runtime, task cancellation, visible tile
  scheduling, renderer handles and in-memory eviction.

D4.1a connects only Iced to this module. The Slint desktop shell and the
Android experiment still use their previous tile readers. The root Cargo
workspace and existing cache format are unchanged.

Tests (HTTP fixtures use local loopback servers, not public tile services):

```sh
cargo test --release --manifest-path foxy-services/Cargo.toml
cargo test --release --manifest-path foxy/Cargo.toml
```

## D4.2a: local kit reader

`local_kit::read_kit` opens the production `.map` + `.ozf2` layers, their
calibration and level headers, and selects/prepares the reference GPX grid.
It preserves the directory search, names, ordering, and mapless `10-Tracks`
kit rule from Iced. `KitNote` / `KitLoadError` leave localization to the caller.
The reader does not write to the kit directory or open the companion Wiki WPT.
Iced retains its existing Wiki loader and optional grid copy to `10-Tracks`.
The Slint local raster renderer will be connected in D4.2b; online rendering,
CI, sessions and the workspace are unchanged by this step.

## D4.6a: Wiki and Wikimapia

`wiki` reads the companion WPT using the existing filename priorities and
actual grid-node filtering, including the FIT Locations import helper. It
never writes to the kit. `wikimapia` (optional feature) owns the unchanged
HTTPS API, bounded polygon/detail parsing, request scheduler and v1 disk
cache. The caller supplies language, localized status labels, user agent
and the final cache directory; `State::default()` is memory-only. Iced
retains its existing keyring identifiers, application-key selection,
localization, task scheduling and cache path. No credentials enter sessions
or the shared cache. Slint integration is deferred to D4.6b.

```sh
cargo test --release --manifest-path foxy-services/Cargo.toml --features garmin-img,dem,wikimapia
```

## D5.1a: production geodata I/O

The optional `geodata` feature exposes `geodata`, `timezones` and
`atomic_write`. `geodata` uses `geoio` and the existing shared model, with the
original per-format source flags, measurements, WPT metadata and track naming
rules (`foxy_core::track_style`). Reads are nonmutating; exports use the original
same-directory atomic replacement. Errors carry typed localization cases or
unchanged parser/OS messages. Iced translates errors with its existing keys.
Timezone lookups use the same bundled dataset and recording-time UTC offset.
The Iced batch worker, WPT duplicate/append policy, session installation and
UI remain unchanged. Slint integration will follow separately.

```sh
cargo test --release --manifest-path foxy-services/Cargo.toml --features garmin-img,dem,wikimapia,geodata
```
