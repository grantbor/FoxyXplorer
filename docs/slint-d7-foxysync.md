# FoxySync — staged shared-service migration (D7d)

## Revised sequence agreed with the owner

D7c.4: Linux owner acceptance 8/8 manual checks. D7a, D7b and D7c
remain accepted with their recorded deferred tests (full/without-print HTTPS,
optional multi-file FoxyDrop selection, and platform-specific acceptance).

The original D7-D9 plan requires two independent peers and real LAN checks.
The owner currently cannot conveniently test the new GUI across machines.
Separate the extraction from the GUI cutover, keeping Iced the working
reference rather than prematurely exposing FoxySync in Slint:

1. D7d.1: extract shared file policy, inventories and receipt stores; retain
   Iced integration and test the shared code on synthetic files.
2. D7d.2: extract existing authenticated networking, discovery, pairing and
   identity storage. Preserve protocol, cryptography, and Iced's actual
   identity/pin directory. Use an explicit storage location for future clients.
3. Extract the independent stable parsing/identity/editor policy portions of
   D7d.4/D7d.5 as appropriate; retain Iced's existing integration and test it.
   Do not claim a new Slint editor guard is implemented until it actually is.
4. Continue D8 for the other desktop functionality and prepare downloadable,
   non-stable, isolated-profile test packages via GitHub Actions. This moves
   packaging preparation earlier than the original release sequence, not the
   stable-release switch. Keep existing Iced stable releases unchanged.
5. Once distributable test builds and independent peers are available, complete
   D7d.3 (Slint UI/lifecycle), remaining D7d.4/D7d.5 integration, and D7d.6/D7e
   on the actual clients. Mixed Iced/Slint peers and both Slint roles are still
   required. The actual platform acceptance and release gates are not waived.

The revised intermediate milestone is extracted and Iced-tested FoxySync,
not full P21/D7 acceptance. Keep the missing Slint integration and multi-node
acceptance explicit when proceeding to D8. No production profile or key
migration, automatic FoxySync start, or stable release while these gates
remain open. Existing integrity/security defects, if found, remain blockers.

## D7d.1 — file policy and receipt stores

- Enable optional `foxy-services/foxysync` for Iced only. Move `Role`, `Phase`,
  `Channel`, `FileStamp`, directory preparation, scanning, filename policy,
  receipt stores, inventory, stamp comparison and actual-kit-grid recognition
  into `foxy-services/src/foxysync/`. Iced re-exports the existing API; the
  network worker, identity paths, GUI, `ImportJobs`, actual geodata parsing,
  editor protection, stable slots and history remain unchanged.
- `transfer.rs` and `exchange.rs` preserve their implementations, filenames,
  receipt JSON fields, size/hash checks, no-clobber publication, replacement
  policy, no-echo behavior and limits. Regular geodata is flat, one-way from
  OK to Coordinator; 2OK is bidirectional and recursive. GPX can still cross
  the wire as before; only the actual loaded kit grid is excluded from automatic
  map import by Iced, not all GPX. Preserve TRK as in the actual extension
  classifier. No wire protocol, identity/pin format or cryptography changes.
- Move 24 existing filesystem/receipt/inventory tests, retaining original
  Iced parsing and networking tests. Add a serialized Role/Channel/FileStamp
  compatibility check and one interrupted-receipt cleanup test per channel.
  The latter drops a partial receipt after pending file writes settle, checks
  that the local file is unchanged, and checks no temporary file or receipt
  remains. This is not a real LAN-disconnect test.
- Add the existing locked `ring` package as an optional service dependency
  and enable the required Tokio file I/O features. No package version change,
  and Slint does not enable the new feature.

### Owner acceptance

```
cargo test -p foxy-services --features foxysync --locked
cargo test -p foxyXplorer --locked
cargo test -p foxy-slint --locked
cargo build -p foxyXplorer --release --locked
cargo build -p foxy-slint --bin foxy-desktop --release --locked
```

Single-machine checks: Iced opens a disposable local kit; FoxySync does not
start on its own; Coordinator can enter Waiting, Stop, and restart without
an available peer; OK can start with an unavailable peer and stop; existing
2OK files and local geodata are unchanged; service shutdown still works.
Use a trusted LAN and test kit with no real operational data. Coordinator
still has the original FoxyDrop/FoxyUpload lockout until process exit.
Existing peer credentials must not be reset just for these checks.
Slint has no new FoxySync UI or automatic network activity. If an independent
peer is available, a small Iced-Iced transfer in both directions is useful;
otherwise defer explicitly. Record that real peer compatibility and pairing
are untested here, not passed. Author checks are source comparison and patch
application; native Rust tests and execution are owner work.

### D7d.1 — owner result

Owner reported 10/10 manual checks passed, and additionally confirmed that
transfer worked in both directions. This is Iced acceptance for the extracted
filesystem service, not acceptance of the still-unconnected Slint client.

## D7d.2 — shared transport and explicit identity location

- Move the existing `network.rs` into `foxy-services/src/foxysync/` under the
  optional `foxysync` feature. Keep the existing v4 hello/discovery messages,
  wire encoding, signature and key-agreement algorithms, authenticated cipher,
  timeouts, retry policy, roles, port 40721 TCP and port 40722 UDP, and listener
  binding policy. The chosen Iced interface/address UI is unchanged. Use only a
  trusted LAN; do not expose these ports to the Internet.
- `Service::new(profile_directory)` receives an explicit path, creates no keys
  or sockets until the service runs, and has no GUI or global config dependency.
  The Iced adapter still resolves the path from `config::path().parent()`;
  legacy `foxysync_identity_v2.key` and `foxysync_peer_v2.json` remain exactly
  there, with the original PKCS#8 key encoding and peer-pin JSON fields. Neither
  is migrated or reset. A future Slint adapter must pass its isolated dev
  profile path; production profile policy remains part of final integration.
  Never use a kit/session directory as a profile, or run two workers against
  the same profile concurrently. No Slint integration on this step.
- Keep the existing private file creation semantics (exclusive creation, Unix
  mode 0600), no automatic peer replacement, and explicit unpair removing only
  the pin. Test new-file permissions on Unix, malformed/unavailable storage,
  independent profiles and pre-existing legacy files. Existing file permissions
  and Windows ACL behavior are not changed or claimed verified by extraction.
- Move all 14 original network tests and add four regression tests: isolated
  identity persistence and legacy compatibility, invalid credentials/storage,
  first pairing saves pins only after both confirmations, and stopping an
  unconfirmed pairing saves neither pin. The two pairing persistence tests use
  actual encrypted TCP sessions on loopback with fresh temporary profiles and
  ephemeral ports; they never read or reset real peer credentials. Tests for
  wrong peer, one-sided reset, reconnection, 2OK transfer/limits and shutdown
  are retained. The dependency `if-addrs` is enabled by the shared feature and
  removed from Iced's direct dependencies; the existing `ring` dependency also
  serves the Iced palette and stays. No package versions change.

### D7d.2 — owner acceptance (pending)

Run the same five locked test/build commands as D7d.1. On Iced, confirm no
implicit start, unchanged Coordinator/OK states, existing pair reconnects
without prompting, normal geodata and two-way 2OK transfer, manual IP and
LAN discovery, Stop on either side, reconnect, exit, and Coordinator lockout.
If a spare peer and isolated test profiles are available, also check first
pairing, refusal/stop and a changed peer key; otherwise rely on the automatic
regression tests for the extraction and defer real fresh-pairing acceptance.
Do not reset an operational peer or disclose key material or verification codes.
Slint has no FoxySync UI or startup behavior changes. The two-client mixed-GUI
and platform matrix remains deferred until the planned packages and integration.
Author checks are source comparison and patch application only; native builds
and test execution are owner work.


### D7d.2 — owner result

Owner reported 14/14 manual checks passed, including automatic discovery,
manual IP, reconnect using existing pairing, one-way geographic and two-way
2OK exchange, no echo, Stop on either side, and Coordinator lockout. Slint
remains unconnected to the service. This does not close the final mixed-GUI
or platform matrix.

## D7d.4 — shared stable automatic import and source-slot identity (extraction)

- Move `ImportJobs`, stable parsing and source-slot replacement into
  `foxy-services/src/foxysync/auto_import.rs`. `foxysync` enables the already
  locked `geodata` feature and its existing production codecs. No new package
  versions or lockfile changes. Keep Slint's features, wire protocol,
  receipt stores, session schema and disk contents unchanged.
- Keep the original one scan and four pending parses per generation, and
  the generation/path checks at delivery. An invalidated worker may finish
  in the background but cannot install its result in the new session.
  The existing Iced UI still rechecks the stamp immediately before applying
  a result. The shared parser checks size/mtime before and after the read,
  including failed parses. Use typed stale errors instead of guessing from
  Russian error text; localize the codec errors through Iced's existing
  adapter. This is the existing metadata-stamp policy, not content hashing.
- Retain the actual-kit-grid test (do not skip all GPX), FIT Locations grid
  node filtering, flat 10-Tracks input policy, and 2OK exclusion. Use the
  existing receipt-derived remote path and `_fromOK` track-name alias.
  Prior Synced objects keep protection even if the receipt ledger changes.
- Reuse live track/waypoint IDs and visibility by original file ordinal,
  with the existing fallback for legacy objects without slot entries.
  `Dismissed` remains keyed by source path and ordinal and survives changes
  to a file, as before. No disk delete or ordinary Undo entry. Only the
  objects of this source path are replaced; unrelated objects stay intact.
- During automatic import, allocate new IDs above all live IDs and both
  reserved slot maps, including absent slots; stage IDs and replacement
  objects before committing, so exhaustion leaves the model unchanged.
  This narrow guard does not change all other editor/Undo allocation paths.
  The actual editor history/protection extraction remains D7d.5.
- Keep Iced's generation checks, task scheduling, map/selection/inspection
  refresh, cache invalidation, status, ownership bookkeeping and autosave
  integration in the adapter. The later Slint integration must handle those
  same effects; no new Slint behavior is claimed.
- Move five existing tests, extend the real grid/ordinary GPX test and add
  six tests: stale successful/failed reads, forbidden and oversize inputs,
  slot identity/dismissal/visibility across replacement, remote protection
  with missing receipt vs local sources, absent reserved IDs and atomic
  exhaustion, and FIT Locations grid filtering. All fixtures are synthetic
  or temporary files; no real kit or peer credentials are used.

### D7d.4 — owner acceptance (pending)

Run the five locked commands from D7d.1. In Iced use a disposable test kit
and, where available, a known independent peer. Check incoming tracks/WPT,
update an existing received source without duplicating it, keep a hidden
object hidden on update, dismiss one source object without deleting its
file or reappearing after the next update, retain unrelated local objects,
keep local vs received source rules, exclude the actual kit grid and 2OK
from map import, and restore the saved session with no automatic start.
Check switching/stopping FoxySync during pending import. Do not edit the
live Coordinator receipt ledger or reset an operational peer for testing.
Slint has no FoxySync UI. If the second peer is unavailable, exercise the
Coordinator's local 10-Tracks scan with test files and defer real transfer
cases explicitly. Tests and native builds remain owner work; full editor
protection/Undo and stale GUI callbacks are still D7d.5/Slint acceptance.

### D7d.4 — owner acceptance

Owner reported 14/14 manual checks passed, including live incoming data,
source update/dismissal, session reload and cancellation on stop/switch.
The follow-up D7d.4-fix1 gates the legacy `load_user_file` helper to tests.

## D7d.5 — shared editor ownership, guarded import and history (extraction)

- Introduce GUI-independent `foxy_core::sync_policy::Slots`: protect both
  `FileSource::Synced` and IDs owned by the automatic importer, reserve
  absent IDs, preserve dismissal by source ordinal, and make an independent
  editable track copy. Ordinary local objects outside managed slots are
  unchanged. Do not invent slot metadata for legacy sources.
- Keep slot reservations when an object disappears from an updated file or
  is dismissed. These use the existing session fields, not a new schema.
  Normalize the next ID after loading and guard allocation against exhaustion.
  A reservation can persist until session reset; no reuse is intended.
- Stage Undo/Redo before consuming the old snapshot. Restore ordinary local
  edits while retaining current managed objects (including visibility) and
  excluding absent managed objects from historical snapshots. Reject ID
  exhaustion without consuming history; remap legacy local ID collisions.
  Managed dismissal remains outside ordinary Undo. The old provisional WPT
  editor may still consume an ID when cancelled; do not reuse that ID.
- Stage the existing duplicate-resolution batch in memory before applying
  it in Iced. A Replace touching a protected waypoint rejects the entire
  batch, with no partial additions or Undo entry; Skip and Load all keep
  their existing semantics. Check managed source overwrite destinations in
  existing export/FoxyUpload entry points. This is an application policy,
  not filesystem access control against external programs or hard links.
- Recheck edit/preview/commit entry points in Iced; discard stale property
  drafts and retire affected edit gestures when a source is replaced. Keep
  Iced UI dispatch, TrackList refresh, rendering and networking adapters.
  No changes to the protocol, credentials, dependency versions or schema.
- Add core history and session tests, guarded batch tests and a shrink/update
  source-slot regression. Slint continues using the ordinary history API;
  its live FoxySync slot maps, editor callbacks and full integration are
  deferred until the D8/test-package milestone agreed with the owner.

### D7d.5 — owner acceptance (pending)

Run the locked D7d.1 test/build set plus `cargo test -p foxy-core --locked`.
Use disposable test kits/receipts and, if available, the existing independent
peer. Check protected track/waypoint edits and stale dialogs, ordinary local
edits, independent track copy, mixed-history Undo/Redo across incoming
updates and source shrink/dismissal, atomic protected Replace with a new
object in the same import, normal Skip/Load all, safe export destination,
source file preservation and session reload. Confirm Slint ordinary edits
and history still work with FoxySync absent. Do not disrupt production peers
or overwrite real geodata to exercise failure cases. Tests and native builds
are owner work. The Iced extraction is an intermediate milestone only;
D7d.3, remaining Slint-specific D7d.4/5 and D7d.6/D7e await test packages.

Owner acceptance: D7d.5 passed all 16 manual checks, including protected
editing, copy/export, history with external updates, atomic import,
session restoration and ordinary Slint editing. The Iced extraction is
accepted. Live Slint FoxySync remains deferred until the interface migration
and GitHub test-package milestone; D8a does not activate it.

## D8a.16 — Slint desktop integration after D8a.15

This supersedes the earlier UI deferral. No Iced crate or Iced application
state is needed for the Slint client. The desktop enables the existing
`foxy-services/foxysync` feature. The GUI-free client drives the v4 service
and coordinator scan/parse jobs. The Slint adapter owns window state, profile
choice, editor refresh and lifecycle. Iced keeps its own UI and task adapter.
No protocol, package version, session format or production profile migration.

Open FoxySync in the toolbar. Start is explicit and requires an open kit
with 10-Tracks. Closing the dialog leaves the peer running. The Coordinator
address selector is for display and copying. The production listeners still
bind all IPv4 interfaces. Use only a trusted LAN. OK accepts an empty address
for discovery or an explicit IP. Confirm matching codes on both machines.
Reset requires two actions while stopped and removes only the partner pin.
The separate foxy-slint-dev profile holds the role, IP, identity and pin.
Do not reset a production pin merely to test another profile.

A pending Coordinator start temporarily prevents new competing operations.
Only successful binding latches the FoxyDrop and FoxyUpload restrictions
until application exit. The saved upload preference survives this lock.
An explicit session clear still resets upload permission. FTP checking on kit
download is independent. A committed session replacement, kit open, clear
or application close retires the client and invalidates outstanding imports.
Neither recovery nor opening the dialog starts networking.

### Checks

From the workspace root run

```sh
cargo check -p foxy-slint --bins --locked
cargo test -p foxy-services --features foxysync --locked foxysync::
cargo test -p foxy-slint --bin foxy-desktop --locked
cargo test -p foxyXplorer --locked
```

With TCP 40721 and UDP 40722 free, the opt-in test starts two peers on
loopback with different temporary profiles and kits. It checks matching
codes, both 2OK directions, a GPX update with preserved ID and visibility,
stopping, reconnecting from pins, and the other peer staying alive.

```sh
cargo test -p foxy-services --features foxysync --locked desktop_pair_transfer_import_and_reconnect -- --ignored --test-threads=1
```

For manual acceptance use disposable kits in a trusted network.

1. With no kit, opening and closing the window must not create keys or
   listeners. With a kit, verify manual start, status, IP selection and copy.
2. Check OK discovery and manual IP with two Slint peers and with Iced in
   each role. Verify code comparison, reconnect, explicit reset, partner
   departure and recovery. Closing the dialog should not stop exchange.
3. Check both 2OK directions and one-way geodata. An actual kit grid and
   2OK files stay off the map. A regular waypoint GPX appears.
4. Update a source while its properties or TrackList are open. Check
   visibility, protected edits, independent copy, export to a new file,
   refusal to overwrite the source, local Undo/Redo and grouping.
5. Remove a managed item and reload a saved session. The source survives
   and the dismissed item stays absent after an update. Legacy objects
   without a usable path and file ordinal are skipped rather than guessed.
6. Verify Coordinator lockout, cancelled and confirmed workspace changes,
   no late map imports, clean shutdown and no automatic restart.
