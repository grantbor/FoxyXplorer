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
