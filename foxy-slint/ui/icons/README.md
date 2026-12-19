# Desktop icons

Most icons are a local subset of [Lucide 0.456.0](https://github.com/lucide-icons/lucide/tree/0.456.0/icons).
The icons `layout-grid-circles`, `funnel`, `broom-sparkles` and
`circle-arrow-up-right-exit` use the [upstream Lucide SVGs](https://github.com/lucide-icons/lucide/tree/main/icons) from a newer revision.
The two square-dashed variants add plus and cross strokes to the original
Lucide square-dashed icon. Slint supplies the toolbar icon colors for the
current theme and command state.

The SVGs in `cursors/` reuse the matching Lucide geometry from this directory.
They use a 2 px black stroke over a 6 px white stroke for a 2 px outline
on each side. The 28 px canvas adds padding around the 24 px glyph.
The pen's black tip is near (1.58, 1.58) in the original coordinates.
Its viewBox places that tip at the (4, 4) hotspot in desktop.slint.

The additional global search icons come from [Lucide 1.72.0](https://github.com/lucide-icons/lucide/tree/1.72.0/icons),
matching the version used by the Iced search. Existing toolbar icons are reused
for session objects, coordinates, terrain, map boundaries and fitting the view.

Licenses: see LICENSE-LUCIDE (ISC) and LICENSE-FEATHER (MIT).
The icons are compiled into Slint's resources; no runtime download is needed.
Retain these notices when distributing desktop packages.
