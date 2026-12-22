# D7.0 / D7a.1 — desktop network service entry and shared HTTPS kit downloader

## Entry and scope

D6 functional migration is closed for progression to D7, with the qualifications in
`slint-d6-final-audit.md` (including eight deferred cleanup checks and the
interrupted legacy Iced performance comparison). D7 follows P18–P21 in
`slint-migration.md` and the accepted D7–D8–D9 release plan. The production
Iced application remains the reference until desktop release acceptance.

The first patch extracts the existing HTTPS service only. It does not expose a
new Slint command, enable any automatic network activity, change the kit server,
FTP credentials, session format, or local kit loader.

### Integration boundary for D7

| Existing reference | Shared service boundary | Desktop adapter responsibility |
|---|---|---|
| `foxy/src/kit_download.rs` | Checked opaque plan, HTTPS transfer, safe extraction, file publication, progress and cancellation | Modal stages, folder chooser, error translation, current-kit/session generation, explicit FTP offer and opening the result |
| `foxy/src/foxydrop/` | Existing LAN HTTP receiver, network address discovery, QR, upload policy | Explicit Start/Stop, destination folder, dialog/status, shutdown and kit changes |
| `foxy/src/foxyupload.rs` | Existing passive FTP client, socket-owning cancellable jobs, manifest/grid checks, transfer policy | Explicit profile access via OS keyring, prepared geodata, options, user-confirmed writes and translated progress/log |
| `foxy/src/foxysync/` | Existing authenticated LAN protocol, roles, two channels, file/receipt policy, auto-import logic | Pairing/lifecycle, selected kit and role, session metadata/slots and history boundaries, command gating and coordinator restrictions |

Only the first row is implemented here. Extract the other rows in their own
reviewable patches; inspect their actual handlers and tests at that stage. Do not
introduce a replacement protocol, generic GUI dependency, or a new credential
store. FoxyDrop is the existing unauthenticated LAN receiver; FTP is the existing
plain FTP protocol; neither should start without the existing explicit user
intent. FoxySync protocol/security must be preserved, not reimplemented from
this summary. D7 must respect coordinator restrictions and the D6 managed-slot
protections. Do not use real credentials in fixtures, logs or support reports.

Slint currently uses separate Tokio runtimes for online tiles, Wiki and DEM;
Iced uses its task executor. The service does not construct an application
runtime. For D7a.2 use an owned desktop worker/runtime and a single active
operation, a small snapshot polled by the GUI (not one callback per chunk), and
a terminal result. Retain the checked plan and job identity; reject stale
results after context changes, cancellation or close. Cancellation must signal
the worker and observe completion, not just abandon a `spawn_blocking` ZIP or
publication task. On shutdown do not interrupt a file already being published.
A result can change the active kit only through the existing local-kit adapter
and after checking the relevant current context. D7a.2 will implement/test these
UI and lifecycle rules; they are not claimed as already implemented.

Use loopback HTTP/FTP fixtures, temporary folders and disposable profiles first;
phone/browser and two authenticated FoxySync nodes are later local acceptance
checks. Keep real profiles, server passwords, pairing secrets and private kit
names out of logs sent for review. No live server request is necessary for the
new unit tests in this patch.

## D7a.1 implementation

- `foxy-services/src/kit_download.rs`, behind `kit-download`, contains the
  existing downloader and its tests. It has no GUI/locale/FTP dependency.
  Both desktop clients enable this optional feature; Android is unchanged.
- `Plan` is opaque: clients obtain it only from the checked preflight, and can
  read the validated destination name with `name()`. `check(input)` keeps the
  Iced preflight contract; `check_cancellable(input, progress)` additionally
  allows an adapter to cancel before/during that HTTPS request. Both validate
  the root listing before the caller chooses a destination. `download` takes
  a checked plan, parent directory and fresh progress token.
- `Progress` retains the existing shared snapshot and file-count semantics,
  including bytes, unknown nested directories and phase. A task has one active
  cancellation waiter; independent HTTPS and FTP tasks have separate tokens.
  Do not reuse a cancelled token. `checking_ftp` is a narrow adapter hook for the
  existing post-HTTPS phase; no FTP connection is made by this module.
- Error categories are locale-independent: `NotFound`, `AlreadyExists`,
  `Failed`, `Cancelled`, `Partial { path, cause }`. The cause is retained as a
  typed error instead of formatting a localized string in the service. Iced's
  existing translation keys and outer error prefix are preserved in its adapter.
  Its stage machine, FTP orchestration, profile lookup, grid comparison, offer
  and open-kit handler remain in place. FTP is still optional and independent of
  successful HTTPS completion.
- Direct dependencies `scraper`, `percent-encoding`, `zip` move from Iced to
  the service. The existing pinned ZIP 9.0.5 and header consistency validation
  stay in place. `axum` is added only as a service dev-dependency for the moved
  loopback tests. Cargo.lock direct edges are adjusted to the existing package
  entries; no registry versions or checksums are changed. Revalidate `--locked`
  locally since the patch author has no Rust/Cargo in this environment.

### Preserved file and request policy

The only production origin is `https://maps.lizaalert.ru/maps/`. A short kit
name or a URL under that root is normalized; the plan requires the exact root
files `2-Coordinates.txt`, `3-Points.zip`, `4-Garmin.zip`. No redirects are
followed. Directory entries must be safe immediate children under the same
origin and root; query/fragment links are ignored. Files and directories are
processed in existing numeric-priority/depth-first order, unnumbered last.

Limits remain 100,000 listing/traversal entries, 8 MiB per listing, 50 GiB
cumulative downloaded bytes, 50 GiB cumulative advertised/validated extracted
bytes and 100,000 ZIP entries. Preserve the existing timeout policy. Reject
unsafe portable names, unsupported archive entry types, ZIP traversal and
inconsistent local/central headers; validate sizes and never replace files.
Reserve a new kit directory (reject an existing name), stage each download on
the same filesystem outside the visible kit, and publish its completed files
and archive without clobbering. On failure/cancellation, report partial path
and cause; already published files remain. This preserves existing behavior,
not a new filesystem-transaction guarantee against external concurrent edits.

## Tests and acceptance

The original downloader tests move into the shared crate, including local HTTP
order, missing/damaged/cancelled partial kits, pre-existing destinations, unsafe
ZIP paths, malformed ZIP headers, symlinks, publication collisions and limits.
Two tests add pre-cancelled preflight and pre-cancelled transfer without a
created destination. The existing loopback test also asserts typed existing-kit
and partial causes. No new test requires the public map server.

Run from the workspace:

```sh
cargo test -p foxy-services --features kit-download --locked
cargo test -p foxyXplorer --locked
cargo test -p foxy-slint --locked
cargo build -p foxyXplorer --release --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
```

Manual reference smoke: in Iced, check a known permitted kit URL/name, cancel
the destination chooser, download a test kit into an empty temporary parent,
check the resulting kit opens, try a non-existing/unsupported kit, try an
existing destination, and cancel a larger test download after one completed
file. Completed files should survive and the partial path should be shown.
If a configured FTP test server is available, check the existing offer still
works; do not enable or change the real FTP profile just for this extraction.
Live FTP acceptance remains in D7a.3/D7c if unavailable now. Slint should start
and open an existing local kit exactly as before. D7a.2 will add its downloader
UI; D7a.3 will extract the FTP read path; D7a.4 will verify full kit integration
and the `10-Tracks` starting-directory behavior from D6.9a.1.

No local Rust execution, live kit download, or FTP test by the patch author is
claimed. Record the owner's actual results before accepting this patch.

## D7a.2: desktop HTTPS dialog and selectable contents

D7a.1 was accepted by the owner (18/18 checks, including the original Iced
real download and cancellation, shared tests, both desktop tests and both
release builds). This step keeps Iced's full-download UI and API unchanged.
The new Slint **Download kit / Скачать** toolbar button is available when no
editor draft, inspection, search, or competing modal operation is active.

### Selection and destination

Select a short kit name or full permitted URL and one of three scopes before
checking the listing. Only the root entries are filtered:

| Scope | Root entries included |
|---|---|
| Minimal / Минимальный | Numbered prefixes 1–4 and the `10-Tracks` directory |
| Without print / Без печати | Numbered prefixes 1–8 and the `10-Tracks` directory |
| Full / Полный | All entries admitted by the original safe listing parser |

Prefix means a decimal number followed by `-`, not a string-prefix match:
`10-Tracks` is not a prefix-1 file and prefix 11 is excluded from the first two
scopes. Missing optional files/directories are not an error. The same three
exact required files are always checked: `2-Coordinates.txt`, `3-Points.zip`,
`4-Garmin.zip`. Selected directories are traversed recursively, including
all nested `10-Tracks` children, with the original safe-name/ZIP policies.
No speculative nested listing or payload download is performed during
preflight. `Plan::root_entry_count` reports selected root entries, not the
recursive file count. `download_scoped` filters the checked plan before
creating the destination; the previous `download` entry point selects Full.
The numeric ordering of selected entries is unchanged. Full is the default
for existing profiles; Slint stores the last selected scope in its existing
`desktop-prefs.txt` on normal exit (no session codec change).

After preflight, show the checked name, scope and selected root-entry count.
The user chooses a **parent** folder explicitly. The service reserves the new
kit subfolder, never merges into an existing directory. Cancelling the native
folder chooser leaves the checked plan available and creates no files. The
current kit's parent is the preferred initial directory; the last successfully
opened kit parent is the fallback.

### Worker, progress, cancellation and open policy

`desktop_kit_download` owns a single request/worker/runtime and terminal
channel. Preflight and transfer have fresh cancellation tokens. The GUI polls
small snapshots every 100 ms; it does not receive one event per chunk. The
progress bar counts completed published files, not bytes or an estimated time.
The displayed byte count is cumulative received data. The denominator can grow
when selected nested directories are discovered, and progress may decrease.
Show the discovery qualifier and publication/extraction phases explicitly.

While the dialog is open, competing session/kit/geometry operations and native
TrackList commands are blocked. Only a terminal result with the necessary
published files can be installed, via a separate **Open kit** confirmation
(including normal success). Never install a cancelled preflight, an error with
no trusted partial path, or a stale result. Cancel during work signals the
worker and leaves the dialog in place until completion. Closing the main
window during a job also requests cancellation; it does not exit mid-write.
After reading/dismissing the result, the user may close the main window again.
The worker is joined on unexpected event-loop exit. Publication of a started
batch is allowed to finish, as in D7a.1.

`ProgressSnapshot.core_ready` becomes true only after successful publication
of each of the three exact root files, including ZIP extraction. A filename
inside a different ZIP does not count. A partial result without this flag
retains its published files and path but has no Open action. With this flag,
including cancellation during optional files or `10-Tracks`, offer Open.
Recheck the three regular files on explicit Open. If the remote `10-Tracks`
directory was absent or not reached, create an empty local work directory at
this point only; never replace a file or accept a symlink at that path. The
existing `PreparedKit` adapter still validates/reads the kit and installs its
layers and grid before the active path is changed. If that fails, retain the
old kit and show an error. A successful install updates the session's active
kit and hence the D6.9a.1 import-directory rule and autosave. Cancelled or
unaccepted results never switch the active kit or rewrite the session.

**Important distinction:** publication of `4-Garmin.zip` does not prove that
an IMG file is valid or selected as the current basemap. The existing kit
adapter opens Ozi layers or a mapless work kit with `10-Tracks`. Where no Ozi
map is included (especially Minimal), the user can open a downloaded IMG via
the existing Garmin file picker. No automatic replacement of the user's
global IMG preference is introduced. Full map/overlay and FTP integration
acceptance remains D7a.3–D7a.4. No FTP connection is made by this patch.

### Verification

Two shared service tests cover scope filtering and actual loopback transfers
for all scopes, sparse optional prefixes, nested `10-Tracks`, selected file
counts and progress, no requests for excluded content, and early cancellation
or failure before core readiness. Existing full/partial tests additionally
check the readiness flag. Slint adds tests for worker completion/join without
network, partial-result readiness, safe preparation of the working directory,
and preference parsing; the existing preference round-trip checks the saved
scope. No external server or credentials are required by the automated tests.

Run the same `--locked` tests and builds as D7a.1. Manually use fresh temporary
parents for the same known kit to exercise all three scopes; verify included
and excluded files, optional missing prefixes and nested tracks, no overwrite,
preflight and transfer cancellation before and after the required files,
normal completion, explicit Open/Close, work-folder import, map display, and
scope restoration after restart. Check a full existing Iced download still
works. Test native dialogs and close/cancel on each desktop platform in D9c.
No dependency versions, Cargo.lock, data formats, authentication settings, or
FTP behavior change. Rust execution, GUI verification, and live downloads by
the patch author are not claimed; these remain owner acceptance checks.


## D7a.3.1: shared FTP transport (source extraction)

The owner confirmed acceptance of D7a.2 and the `f86518dd` baseline. Preserve
its three download scopes, scope preferences, explicit Open action and
partial/core-ready semantics. Linux is the intermediate manual test platform;
Windows and macOS native acceptance remains mandatory at D9c. The owner has
an FTP test environment and agreed to a separate Slint development keyring
entry; implementation of that entry is deferred to D7a.3.2.

This patch moves the existing passive-mode FTP client, upload worker, read
worker, manifest/grid checks, staging/publication and transport tests from
`foxy/src/foxyupload.rs` into `foxy-services/src/ftp.rs`. The optional `ftp`
feature depends on the existing `kit-download` feature (shared progress and
safe name validation). Both desktop packages enable it; Android, protocol,
wire formats, file policies, retry/timeout values and dependency versions are
unchanged. No dependency is added; Cargo.lock should remain unchanged.

Each shared job receives an explicit translation function. Iced supplies its
existing `i18n::translate` function, including the same named placeholders.
The shared library has no Iced GUI dependency, global locale or keyring access.
The Iced adapter retains the exact production keyring namespace and JSON
profile schema. No credentials are copied or migrated by this patch. Slint
has no FTP UI or actual FTP network activity yet. FTP settings and the explicit
check/offer are D7a.3.2; confirmed retrieval and ordinary geodata import are
D7a.3.3. FTP remains plain, unencrypted FTP.

The moved tests still cover validation, MLSD/NLST, grid checks, read-only
scan/retrieval, duplicate-safe publication, logs without credentials, socket
cancellation and upload length confirmation. A new shared test covers separate
translation functions and formatting. The Iced-specific offer assertions are
kept in an adapter test that obtains a manifest from a loopback FTP fixture.
No external server or production keyring is used by these automated tests.

Run from the workspace root:

```sh
cargo test -p foxy-services --features ftp --locked
cargo test -p foxyXplorer --locked
cargo test -p foxy-slint --locked
cargo build -p foxyXplorer --release --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
```

Manual regression: Iced FTP settings still read the existing profile, checking
FTP remains opt-in when downloading a kit, the offer retains matching/missing
versus different-grid behavior, confirmed retrieval does not replace existing
files, and ordinary import handles the result. Test an upload to a disposable
FTP folder, and cancel a larger operation. Use test credentials and copies of
kits. Verify Slint still downloads all three HTTPS scopes and opens kits as
in D7a.2. Do not run any FTP action from Slint yet. Record actual owner results;
no compilation, live transfer or GUI acceptance by the patch author is claimed.


## D7a.3.2 — Slint development FTP profile and explicit preflight

Baseline: owner snapshot `bab054f8d2931138344f20e2fc1feac71fe79edf`;
owner reported all 12 D7a.3.1 manual regression checks passed on Linux.

The download dialog now has a separate **FTP settings** button and a
**Check FTP for tracks and waypoints** checkbox, off every time the dialog
opens. The settings use native keyring service
`FoxyXplorer.SlintDev.FoxyUpload`, account `ftp-connection`, with the shared
FTP profile schema. Never read or overwrite the Iced production entry.
All fields stay out of preferences, sessions and logs; the saved password is
never filled into the UI. Leaving the password blank retains it only for
unchanged connection fields. Credential operations run off the UI thread;
a cancelled read cannot start a scan later, and a native save is allowed to
finish before leaving its dialog. No plaintext fallback. Plain FTP itself
remains unencrypted.

After an entirely successful HTTPS transfer and explicit successful **Open
kit**, an opted-in operation loads the Slint profile and uses the existing
shared FTP read-only scan. It lists PLT/WPT and downloads only GPX needed
for the reference-grid check. Report counts and matching, missing or different
(unverifiable) remote grid; a different or unverifiable grid blocks retrieval.
Missing folder, empty folder, missing profile, error and cancellation leave
the installed kit usable; missing FTP folder is not created. Do not fetch
PLT/WPT, import anything, or upload from Slint yet: the actual confirmed
retrieval/import is D7a.3.3. Partial or cancelled HTTPS downloads never
start FTP, even if the required files suffice for opening. Keep normal modal
and cancellation guards active until scan completion or abandoned keyring read.

Owner clarifications supersede the D7a.2 directory policy above:

- Root `10-Tracks` on HTTPS is always empty. All three scopes create it
  locally on successful download, even if omitted in the listing; never
  request its listing or descendants. Other selected directories remain
  recursive. For a partial result the existing explicit-open fallback
  creates it if needed. No overwrite or symlink following is introduced.
- When explicitly opening a newly downloaded kit, choose the reference grid
  only among extracted GPX members of `3-Points.zip` (including nested
  layouts, using the existing largest valid grid rule among those members).
  If the archive/member is missing, damaged or unsafe, do not substitute a
  GPX from another archive or `10-Tracks`. Compare FTP to the new kit's own
  grid rather than an embedded session grid. Manual opening and session
  restoration retain their established behavior; Iced grid selection is
  unchanged.

Automated coverage: zero HTTP requests to the reserved work directory in
all scopes, missing directory entry, recursive non-work directory transfer,
core readiness, competing GPX in 10-Tracks and missing/damaged points archive,
symlink rejection, separate credential namespace, profile validation and
password retention, explicit translation, FTP offer classification and a
loopback scan with no PLT/WPT retrieval or upload. Run the same five locked
commands listed for D7a.3.1. No dependency or Cargo.lock change. Live FTP,
native keyring/GUI, compilation and platform verification remain owner tests.


## D7a.3.2a — explicit Clear session command

Owner requested a separate **Clear session / Очистить сессию** button next
to Save session; no automatic clearing on kit selection or HTTPS download.
Confirm the irreversible operation before retiring live objects, embedded
and kit overlays, history, local kit destination, filters, transient edits,
selection, inspection and TrackList, and the previous portable-session pointer.
Keep the development profile and credentials, regional IMG and selected XYZ
provider, language, theme, preferences and all user files. Reset to the
existing startup camera and Pan tool; XYZ stays offline. A configured usable
IMG becomes active, as in Iced. The internal autosave is replaced with an
empty checkpoint using the existing serialized final-flush path (rather than
removing the recovery file); failed checkpoint writes are reported and retried
where possible. No separately saved session, source geodata, kit, backup or
disk cache is deleted. This is not Undoable. Disable the command during
import/export/download, property dialogs, native dialogs and active gestures.

Owner reported D7a.3.2 manual checks 18/20 successful; the two untested cases
(full/without-print HTTPS scope, and FTP missing reference grid) remain deferred
for later acceptance. Automated coverage for the new command checks state,
metadata, history, overlays, stale checkpoint generation and preservation of
source/portable files. Run `cargo test -p foxy-slint --locked` and
`cargo build -p foxy-slint --bin foxy-desktop --release --locked`.


## D7a.3.2b — minimal-kit reference grid and developer download simulation

Owner accepted D7a.3.2a with fix1: 11/11 manual checks successful. Reported
that a minimal kit did not show its GPX reference grid or move the camera;
a kit with raster maps worked. Source inspection confirms the old camera
fit was raster-only. The real points archive was not supplied, so its GPX
members and format are not assumed to be verified.

- A fresh/simulated download now reads bounded GPX member bytes directly
  from the validated `3-Points.zip` (32 MiB/member, 64 MiB total, at most
  1024 GPX members). A missing or overwritten extracted GPX does not change
  the reference grid. Existing unsafe/symlinked extracted paths and duplicate
  member paths are rejected; an existing regular extracted member path is
  only used for the adjacent Wiki layer. No re-extraction or source write.
  Diagnostic notes report the number of GPX members and usable grid nodes.
  No usable grid produces a visible warning, not a substitute from 10-Tracks.
- Slint manual opening/restoration prefers this same archive when present.
  Manual raster kits keep their legacy grid search if that archive has no
  usable grid; legacy kits without the archive and Iced keep the old search.
  Fresh/simulated download remains strict even if raster maps are present.
  This supersedes the extracted-member selection in D7a.3.2 above.
- Explicit opening fits Ozi bounds as before, falling back to the new kit's
  own reference-node bounds if there is no usable raster fit. Cap the
  grid-only fit at continuous zoom 16 (for tiny/single-node grids). Session
  restoration does not recenter; saved cameras and visibility flags remain
  authoritative. No automatic clearing or network enabling is introduced.
- Development CLI: `./target/release/foxy-desktop --simulate-kit "/path/to/kit"`.
  The existing Download button becomes Simulate kit. The input shows the
  fixed local directory, keeps the normal explicit FTP checkbox and settings,
  and validates the three required regular files and optional work directory.
  Clicking Simulate download goes to the normal result/Open kit stage without
  issuing a single HTTPS check/download, extracting or overwriting anything.
  The explicit Open kit handler creates 10-Tracks only if needed and installs
  the kit exactly as for a real download. FTP, if opted in, is real and uses
  the directory basename; use a disposable test copy with the corresponding
  remote folder name. The mode is process-local; normal launch is unchanged.
  It tests post-download installation/FTP, not actual HTTPS transfer/scopes.

Tests cover archive-only reading, replaced extracted GPX, nested layouts,
missing/damaged/unsafe archive, no usable GPX and legacy raster fallback,
mapless fit including one node, CLI option validation, and local simulation
validation without file creation until explicit open. No new dependencies,
Cargo.lock changes, Iced behavior changes, or protocol changes. Run the five
locked commands from D7a.3.1; native compilation and live-kit verification
remain owner checks. If a real kit still lacks GPX, report the terminal line
containing `3-Points.zip: ... GPX member(s); ... usable grid nodes` (or its
archive error), without private coordinates or FTP credentials.


## D7a.3.3 — confirmed FTP retrieval and ordinary geodata import

Owner accepted D7a.3.2b: 10/10 manual checks successful, including the
mapless kit's grid, camera fit and local simulation with/without FTP.
The two deferred D7a.3.2 cases remain in the acceptance list; the missing
remote grid can now be checked as part of this retrieval stage.

- A preflight result retains exactly the checked profile (in memory only),
  kit path and remote manifest. No PLT/WPT is retrieved until the explicit
  **Download from FTP / Скачать с FTP** action. A missing remote grid needs
  a deliberate confirmation of the displayed warning, as in Iced. A changed
  or unverifiable remote grid, empty/missing directory, cancelled or failed
  check never enables retrieval. Check the current kit path and grid again
  before consuming the offer. Do not retry a consumed offer automatically.
- Reuse `foxy_services::ftp::fetch_kit`, not a second FTP implementation.
  The existing read-only worker rechecks the remote manifest before transfer
  and again before publication, stages PLT/WPT together, preserves existing
  local names (numbered suffix on collision), and rolls back its own partial
  publication on ordinary failure/cancellation. The Slint adapter checks
  the required local files and directory safety before starting retrieval.
  No upload, remote folder creation, GPX replacement or protocol change.
- The modal shows the bounded, credential-redacted transport log, completed
  files / total and elapsed time. Cancel closes registered FTP sockets and
  signals the outer runtime; wait for its terminal result before dismissing.
  The progress count describes transferred files, not necessarily publication.
  A late cancellation racing with a successful publication reports the saved
  files and never launches an import. On failure keep the already opened kit.
- The successful result keeps the journal visible and offers a separate
  **Import into session / Импортировать в сессию** action. Closing that result
  leaves the saved files for normal manual import. On confirmation, hand only
  the published paths from this batch (not the whole 10-Tracks directory) to
  the existing `ImportDisplay`. Its parsing, WPT duplicate choices, protected
  object checks, history, live IDs and session publication are unchanged.
  Cancelling that import retains the downloaded files. No automatic clearing.
- Local fixture coverage exercises scan versus confirmed retrieval, successful
  PLT/WPT transfer and normal parser/application/duplicate skip, absent remote
  grid, changed manifest before and after transfer, cancellation after one
  file has been staged, preservation of a colliding local file and redaction
  of echoed credentials. The offer and import handoff reject a different
  active kit. Iced and shared transport code are unchanged; no Cargo.lock
  or dependency changes. Run `cargo test -p foxy-slint --locked` and
  `cargo build -p foxy-slint --bin foxy-desktop --release --locked`.
  Native compilation and execution remain owner checks. Use disposable
  local kits and a test FTP folder with the same basename via --simulate-kit.

## B1.1 — FTP retrieval for an already open kit

The ordinary Import geodata command (Ctrl+G) offers local files or FTP when a
kit is open. Without a kit it still opens the native file chooser immediately.
FTP uses the existing profile, scan, grid compatibility checks, confirmation,
progress and import handoff. A local kit does not require the HTTPS archives;
the destination must still be a regular kit directory with a regular
`10-Tracks` directory (created only upon confirmed retrieval if absent).
The HTTPS installation path retains its required-archive validation.

Both entry points show the total PLT/WPT counts and the missing counts.
The shared `KitManifest::missing_counts` and `ftp::fetch_kit_missing` match
Android: case-insensitive filename comparison against geodata files directly in
`10-Tracks`, not the current session, not nested folders such as `2OK`.
No file-content comparison is performed. When no names are missing, the missing
option is disabled; the explicit all-files option still saves repeated downloads
under unique names. Both modes retain full remote manifest revalidation, no
overwrite, and the explicit import step for only the newly saved files.

Manual checks:
- Open an existing local kit and choose local files; the previous multi-file
  dialog and import behavior are unchanged. Cancel the source choice.
- With a matching remote grid, an existing local PLT (including case
  differences) and a missing WPT, choose Only missing. Verify that only the WPT
  is transferred, saved, and offered for import. Repeat: Only missing is disabled.
- Choose All files explicitly and verify the original files remain intact.
- Check the same offer after HTTPS kit download. Test a missing remote grid,
  mismatched grid, missing FTP profile, FTP failure and cancellation.
- Check a mapless local kit: lack of required HTTPS archives alone must not
  prevent the FTP check. The existing remote-grid verification rules still apply.
