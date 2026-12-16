# D7b — FoxyDrop migration

## D7a.4 owner acceptance

The owner reported 8/8 manual D7a.4 integration checks passed, after D7a.3.3
(16/16) and the separate session-clear and kit-simulation fixes. D7a is accepted
for continuing the Linux migration. Real HTTPS downloads in the no-print and
full scopes remain deferred to final acceptance to avoid unnecessary traffic
on the working server. Windows/macOS checks remain deferred as agreed. These
are not claims of fresh automated test results.

## D7b.1 — shared service extraction

- `foxy-services::foxydrop`, gated by the optional `foxydrop` feature, owns
  IPv4 discovery, the existing `/` page and `/upload` multipart endpoint, file
  staging/publication, limits, lifecycle, actual URL and QR matrix. It has no
  GUI, profile/configuration or map-import dependency. No service starts
  merely by constructing it. The caller supplies language/translation function
  pointers (same Iced keys `msg_0409`–`msg_0419`), owns the Tokio runtime and
  serializes its UI phases; wait for `finish_stop` before another start.
- Existing Iced `foxydrop` module is a thin adapter with its canvas QR painter;
  its App phase machine, session/config folder logic and coordinator lock are
  unchanged. Concurrent starts of the shared service are serialized.
- The current source supports GPX, MS, PLT, KML, WPT, FIT and TRK. The last two
  are newer than the migration plan / old guide and are intentionally retained.
  Existing 100 MiB per file, two simultaneous uploads, timeout, sanitization,
  streaming staging, no-overwrite hard-link publication, HTTP response contract
  and port fallback are retained. The server does not import map objects.
- `Cargo.lock` moves only existing dependency edges from Iced to the optional
  service; no registry package or version is changed. `if-addrs` remains a
  direct Iced dependency because FoxySync uses it too. Slint will enable the
  optional feature when its controller is integrated in D7b.2.
- This extraction preserves the existing graceful stop and 15-second join
  timeout. Normal stop and idle service drop are covered by loopback tests;
  forced termination of stalled connections, runtime ownership, app exit and
  actual phone interoperability must still be audited in D7b.2/D7b.3. Do not
  treat the idle-drop test as acceptance of shutdown during an active upload.
- HTTP has no TLS or authentication: use a trusted LAN only; no firewall or
  router configuration is performed by the service.

### Automated tests (to run on the owner's machine)

```sh
cargo test -p foxy-services --features foxydrop --locked
cargo test -p foxyXplorer --locked
cargo test -p foxy-slint --locked
cargo build -p foxyXplorer --release --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
```

Moved filename, collision and temporary-file tests; added QR/locale tests and
real localhost HTTP tests covering explicit start, occupied-port fallback,
stop/restart, missing folder, concurrent starts, all seven extensions, byte
integrity, no-overwrite publication, destination changes, invalid extensions,
two simultaneous uploads, disconnect cleanup and idle service drop. These
use temporary folders, ephemeral ports and no external network. The Rust
compiler is not available in the patch-authoring environment, so their results
and the Iced/Slint build and manual acceptance remain owner checks.

## D7b.2 — Slint interface and lifecycle

D7b.1 owner manual acceptance: 12/12 passed, including phone/browser transfer,
collision suffix, close-dialog/Stop/restart and Slint kit/FTP regression checks.

- Slint enables the existing shared service feature. Its `DropDisplay` owns
  a lazily created Tokio runtime, the service, selected interface, actual
  listening address and an explicit pending Start/Stop job. The 100 ms GUI
  timer consumes only completed tasks and checks for unexpected server exit.
  Opening the dialog does not start the service; closing it does not stop it.
- The FoxyDrop button is in the lower action bar next to the session actions
  to avoid crowding the existing top toolbar; it is marked green when running.
  The modal supports IPv4 selection/refresh, explicit native folder selection,
  Start/Stop, actual URL, QR (four-module quiet zone) and Slint clipboard copy.
  All shared server messages have the existing Russian and English translations.
  The HTTP page follows the desktop language. Map/list actions are guarded
  while the dialog is open, including auxiliary TrackList edits.
- The folder and IP are changeable only when stopped. If the selected interface
  disappears, show an error and require a new explicit Start. The shared server
  still prefers 8070 and falls back on a free port on address-in-use. The picker
  suggests the current kit's existing 10-Tracks or kit root; it does not select
  or create a folder automatically. The chosen folder remains in memory until
  exit, even if a different kit is opened. Session persistence, legacy folder/
  port preferences and kit/session switching semantics belong to D7b.3.
- Closing the main window while Starting/Running/Stopping requests a stop and
  displays the dialog. After the phase becomes Stopped, close the main window
  again (consistent with the existing kit-download close handling). The runtime
  is also retired after event-loop exit. The shared graceful stop/15-second
  timeout is unchanged; forced shutdown of stalled uploads and the full session
  integration still require the D7b.3 audit. No automatic import, no firewall
  changes, no automatic start. Use a trusted LAN only.
- No new dependencies/versions or lockfile changes. Four controller tests
  exercise explicit Start, occupied port, HTTP reachability, Stop/restart,
  stop while starting, invalid folder/retry, QR modules/quiet zone and both
  languages. Shared transport and Iced are unchanged. Author-side checks are
  patch application and static inspection only, not Rust or Slint compilation.

```sh
cargo test -p foxy-slint --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
```


## D7b.3 — session folder and bounded shutdown

D7b.2 owner manual acceptance: 18/18 passed, including phone/browser QR and
file transfer, collision protection, close-dialog, Stop/restart, main-window
close and kit/FTP regressions. This is not a claim of fresh automated tests.

- Slint captures the live receive directory in the existing `foxydrop_folder`
  field of portable saves and profile-local recovery snapshots. A successful
  choice requests autosave. Startup/session opening restores the field even
  if the folder is unavailable; Start validates it. No directory is created
  or service started merely by restoring. Clearing the workspace clears the
  receive directory, while a different successful kit installation resets it
  and reopening the same kit keeps it. The picker suggests only an existing
  `10-Tracks`, as in Iced. No new session fields or version.
- D7b.3 initially required explicit Stop before workspace changes; owner
  feedback supersedes this in D7b.3a below. Save and map operations remain
  available with the dialog closed.
- Iced legacy `drop_folder` is a fallback from its `config.json` when the
  session field is empty; Iced persists the preferred `drop_port` there.
  Slint deliberately does not read or write the production Iced profile. It
  uses the existing session field and its own optional `drop_port` preference
  (default 8070, 0 selects a free port) in `desktop-prefs.txt`. Production
  legacy settings import remains part of the later profile/settings migration.
- Shared server still uses the same Axum router, page, HTTP/1 protocol and
  upload limits. The accept task now owns all Hyper connection tasks in a
  JoinSet, closes the listener on shutdown, signals pending multipart reads,
  drains for up to five seconds, then aborts and joins remaining connection
  tasks. Stop/Drop cancels unfinished uploads; a complete file already being
  published may finish. Existing file publication is still no-overwrite.
  Arbitrary blocked OS/filesystem operations or process termination cannot be
  guaranteed to clean up temporary files; exercise the ordinary local disk
  paths and platform-specific cleanup during acceptance. Explicit Stop and
  normal window-close behavior are otherwise unchanged. The two Hyper crates
  were already in the lockfile; only direct optional dependency edges change.
- New tests cover live socket shutdown with two incomplete uploads and an
  incomplete header, cleanup on active service Drop, restart, persisted
  folder round trip/switch/clear and isolated port preference. Existing tests
  retain all seven extensions, byte integrity, collision protection, parallel
  limit, occupied port, QR and invalid/missing directory. Author-side checks
  are patch application/static inspection, not compilation. Test real phone
  transfers and permission/size errors; platform firewall and filesystem
  behavior on Windows/macOS remain deferred to D9c. Coordinator lock remains
  scheduled for D7d.

```sh
cargo test -p foxy-services --features foxydrop --locked
cargo test -p foxyXplorer --locked
cargo test -p foxy-slint --locked
cargo build -p foxyXplorer --release --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
```

## D7b.3a — silent automatic stop

D7b.3 owner manual check: 18/19, including partial-upload cleanup and real
phone transfer. Item 9 was not checked because the existing page selects
one file per operation by design (no `multiple` attribute, sends
`file.files[0]`). This is not a Firefox-specific restriction. Verify
several successive phone transfers; multi-selection is not introduced.

- Slint silently retires FoxyDrop on successful session/kit opening (manual,
  HTTPS or simulation), confirmed clear and normal application exit. No
  FoxyDrop prompt or second close action. Cancelled or failed selections and
  merely opening the download dialog keep the existing server running.
- A workspace change replaces the service and its directory ownership before
  changing the receive folder. The previous service is signalled immediately
  and all pending Start/Stop and connection tasks are joined on the runtime.
  The GUI may install the new workspace during retirement; a new Start is
  disabled until retirement completes. A completed file in the old folder is
  retained; incomplete uploads never publish into the new folder. Reopening
  the same kit still stops the service but retains its configured folder.
- Exit signals Stop after existing save checks and hides the main window on
  the first close; the normal post-event-loop shutdown joins pending tasks.
  Existing non-FoxyDrop guards, including unsaved-data and autosave-error
  handling, are unchanged. Shared HTTP service, Iced and lockfile unchanged.
- New controller tests exercise retirement with a real incomplete upload,
  a second workspace transition during Stop, directory isolation, restart,
  one-close shutdown and retirement during pending Start. Author validation
  is static inspection and patch application only; owner compiles/tests.

## D7b.3b — confirmations inside the main window

Owner reported that native message dialogs can disappear behind the Slint
main window despite passing the parent handle. All seven application-owned
confirmation sites now use one in-window confirmation layer: remove objects,
clear session, discard unsaved session changes, normalized session-file
replacement, export/WPT+ replacement, properties track-save replacement,
and exit after an autosave error. Native file/folder choosers (and their
own overwrite checks) are retained. The app does not open a second native
message window, start a nested event loop, or add a FoxyDrop prompt.

The full-window input shield and keyboard capture keep the workspace inert;
Cancel is initially selected, Escape cancels, Tab or arrows select the
response, and Enter/Space activate it. TrackList commands and competing
native dialogs are guarded while one continuation is pending. A prepared
preview, object IDs, or selected destination are owned by the continuation
until the user answers; the slot is taken before executing it. No mutable
state borrow spans the confirmation. Cancel does not replace the session,
write the destination, delete objects, or stop FoxyDrop. On confirmed exit
after an autosave error, ordinary close finalization runs once before hide.

Manual Linux acceptance: clear/remove (mouse, keyboard, menu, Escape and
confirmation); attempt map/list/TrackList actions and a second dialog while
waiting; switch applications and return; discard unsaved changes; WPT+
and normalization-triggered overwrite; close after autosave failure if a
safe isolated test profile is available; confirm FoxyDrop silent stop and
repeat ordinary import/export. Check dark/light and both languages. Existing
native file picker modality is not changed by this patch. Author validation
is source inspection and patch application only; owner compiles/tests.

## D7b closeout — Linux owner checks

D7b.3a: 8/9 manual checks passed, including silent shutdown, kit/session
changes, cancelled selection, partial-transfer cleanup and restart. The
remaining successive-phone-transfer check is deferred at the owner's
request; selecting multiple files in a single browser operation remains a
possible future enhancement, not a change to the accepted single-file
contract. The owner reported no new failure of single-file transfer.
The D7b.3b interactive confirmation checklist was marked 11/11; its
pasted textual report repeated the D7b.3a checklist instead. Cross-platform
native checks remain deferred to D9c.
