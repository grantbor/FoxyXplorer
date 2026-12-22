# B1.2 — Metric map scale

Both Slint interfaces use the same `foxy_core::map::scale::ScaleBar`,
`ScaleDisplay` adapter, and `MapScaleBar` component. Ground resolution
is Web Mercator world metres per logical pixel multiplied by the cosine of
the latitude at the center of the view. This is a local scale, not a length
calculation across the whole screen. A nice metric distance (1, 2 or 5 times
a power of ten) is selected to fit at most 140 logical pixels or 36% of the
viewport width. The actual length of the displayed line follows that distance.
The camera zoom is continuous; neither integer tile zoom nor device DPI is
used. No geometry, map rendering or session data is changed.

The desktop ruler is placed at the lower left of the map, above provider
credits and Wiki status; short windows shift it clear of the tool column.
Android places it at the lower right, above credits, DEM and Wiki footers.
The service indicators stay in their former corner. The floating list's lower
limit accounts for the ruler; no map resize is involved. Both rulers are
noninteractive and legible on a light or dark map. Extremely small viewports
can hide the ruler rather than overlap controls.

Manual acceptance:
- Pan north/south at a fixed zoom, then zoom with the wheel or pinch.
  Check the label and the line length change with ground resolution.
  East/west pan alone at constant latitude does not change the scale.
- At latitude 55°, zoom 13, a 1 km scale is about 91 logical pixels wide
  on a viewport wide enough for a 140 px ruler. At 60° the same zoom
  gives about 105 logical pixels per kilometre.
- Fit a kit or track, restore a session and switch among IMG, OZF and
  XYZ. Verify the scale follows the camera rather than the map source.
- Resize the desktop, toggle fullscreen, change its language, and rotate
  the Android screen. Verify the ruler remains legible and noninteractive.
- Enable DEM and Wikimapia and start FoxyDrop/FoxySync on Android; check
  the footers and service badges. The floating lists must not cover the
  bottom ruler under normal screen dimensions.
