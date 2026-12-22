# B1.3 — Insert track points on the desktop

In D (edit vertices), an unmodified left click that hits a selected visible
track's original edge, but not an existing vertex, inserts a new point at the
nearest projected position on that edge. The tool still supports vertex
selection, Ctrl/Shift range/additive selection, dragging existing points,
Alt-subtractive rectangles, and its previous keyboard commands. If a
TrackList window is open, its existing single-track edit scope applies.
Unselected lines, hidden tracks, implicit closures, singletons, and breaks
between distinct source runs or segments cannot be used to insert a point.

The mobile editor and the desktop now share `prepare_track_point_insert`.
It validates the checked source allocation, rejects protected/Synced tracks,
snaps to the exact source edge, and recomputes track statistics without
changing the other points or segment boundaries. As before on Android, the
new point has no invented time, altitude, HDOP or measured GPS speed. The
existing two-million-point insertion limit is shared as well.

The desktop additionally validates the live scope and managed-slot policy.
A successful click commits one ordinary geometry/history transaction, selects
the exact new point, rebuilds TrackList rows/markers and requests autosave.
Existing stale event tokens are retired. The usual renderer replacement
policy is unchanged; B1.5 will address live rendering during dragging.
Android retains its previous draft, drag, apply/cancel and local undo behavior.
Alt-click deletion and changes to polygon modifiers are deferred to B1.4.

Manual acceptance:
- Select a track, activate D, zoom in until adjacent points are more than
  two vertex hit radii apart, and click the segment slightly off the line.
  The new point must appear exactly on the line and be selected. Drag it
  with the existing D-tool, then Undo/Redo the two separate operations.
- Repeat with the track's point table open. The new row is selected and
  revealed, old rows retain their original coordinates and metadata.
- Click an existing vertex, Ctrl/Shift-click, and draw selection rectangles.
  No points should be added by these gestures.
- Check nearby unselected, hidden and protected tracks; only an eligible
  selected track (or the open table's track) can be edited. A click between
  separate segments or invalid-coordinate runs must not connect them.
- Check a multi-segment track, undo/redo, and subsequent export or session
  reload. On Android check the same touch insertion, including dragging the
  inserted point before release and undo/cancel of the draft.
