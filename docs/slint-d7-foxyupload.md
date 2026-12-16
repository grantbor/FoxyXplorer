# D7c — FoxyUpload migration

## D7c.1 — shared transport and explicit upload settings

The shared FTP client (`foxy_services::ftp`), profile validation, asynchronous
credential tasks, RU/EN messages, and the isolated Slint development keyring
adapter already exist from D7a.3.1–D7a.3.2. Do not fork the transport or add
another profile for uploads. The Iced production service/account remain
`FoxyXplorer.FoxyUpload` / `ftp-connection`; Slint development continues to use
`FoxyXplorer.SlintDev.FoxyUpload` / `ftp-connection`. The entire connection
profile remains exclusively in the native keyring. No plaintext fallback,
change to Wikimapia credentials, or change to Iced.

- A dedicated FoxyUpload settings entry beside FoxyDrop is available without
  an active kit. It opens the existing guarded in-window FTP settings flow
  in settings-only mode. Opening the page does not load credentials or
  start any network task; the profile editor is an explicit action. Neither
  Enter nor a stale check callback can start a kit download in this mode.
- `ftp_enabled` is a global development preference (default false). It is
  captured on normal exit along with other desktop preferences, and only
  the boolean is persisted there. Changing it does not initiate a network
  request or change a session. The checkbox controls permission for the
  future upload actions, not the existing explicit read-only kit FTP opt-in.
  Preserve the accepted D7a behaviour, including simulation. D7c.2/D7c.3
  must enforce the flag in callbacks as well as action visibility; coordinator
  gating remains D7d work.
- Both settings entry points use the same validated profile and existing
  asynchronous keyring adapter. Retain the saved password only for an
  unchanged connection when the password field is blank; the password is
  never populated into a text field. Saving the profile is explicit; closing
  its editor returns to the originating page. A flag change on the settings
  page is immediate, as with other desktop preferences.
- No upload or local staging action is introduced here. The session's
  existing `ftp_remote_folder`, selected object snapshot, local staging,
  confirmations and upload reports will be integrated in D7c.2/D7c.3.
  Neither the session schema nor the shared transport changes in this patch.

New unit tests cover default/legacy/invalid boolean preferences, preference
round-trip without credentials, and the settings-only guard against both
real and simulated downloads. Existing profile validation, namespace and
credential worker tests remain in `desktop_ftp.rs`. Author validation is
source inspection and forward/reverse patch application; Rust compilation,
unit tests and native GUI/keyring acceptance remain owner checks.

## D7c.1a — disable uploads on explicit session clear

D7c.1 Linux owner acceptance: 10/10 manual checks passed. At the owner's
request, confirmed Clear session also turns `ftp_enabled` off because the
active kit and its remote destination are retired. The existing confirmation
mentions this consequence; cancelling it leaves the flag unchanged. This
is not an extra confirmation or an automatic change on opening a kit/session.
The saved keyring profile and explicit read-only FTP checks are unaffected.
The existing normal-exit preference capture persists the disabled flag.
Subsequent upload actions must still validate the active kit and remote
folder independently of the flag (D7c.2/D7c.3).

Owner checks: enable uploads, cancel Clear session, verify still enabled;
confirm Clear session, verify disabled and no remote folder; exit normally
and restart, verify disabled; reopen the FTP profile without re-entering
credentials, and check that explicit kit FTP reading still works.

## D7c.2 — selected-object local preparation

D7c.1a Linux owner acceptance: 5/5 manual checks passed. The flag is reset on
confirmed session clear; explicit read-only FTP checks and keyring are intact.

- When enabled, FoxyUpload exposes Cloud Upload in the tracks/areas panel and
  Cloud WPT / Cloud WPT+ in the waypoint panel, with the respective live
  selection (including selected hidden objects). They are unavailable without
  an opened kit. Unlike the Iced standalone fallback, Slint preparation here
  requires an existing direct `10-Tracks` directory; it never creates an upload
  directory outside a kit. Missing or redirected directories are rejected again
  on invocation. The ordinary Export and Properties Save workflows are unchanged.
- Capture the selected Arc objects and current kit before any native file
  chooser or confirmation; do not hold state/controller borrows during the
  chooser. PLT uses Description or, if blank, the track name; share FTP filename
  sanitization, reject unsafe names and case-insensitive collisions within the
  batch before writing. WPT uses a new/save destination and WPT+ picks an existing
  file, strictly within `10-Tracks`. The shared WPT+ codec retains unrelated
  records, compares stored fields without source IDs, skips duplicates and
  refuses malformed input. No live object or Undo/Redo changes.
- The in-window preparation dialog lists all create/replace/append operations
  and the remote folder. Defaults to the kit basename, or the saved session
  override. Validate the folder with the shared FTP validator. Cancel means no
  writes. On acceptance recheck all destinations before writing and again
  immediately before each write. New outputs use no-clobber publication;
  existing outputs use the ordinary atomic file codec, only after confirmation.
  Reject symlinks, directories and changed destinations. External concurrent
  replacement of existing files after the last check is not a supported use.
- Local writing runs off the GUI thread; the ordinary export gate protects the
  workspace and window-close request until completion. A failed batch lists
  completed local files plus the first error; those already committed remain
  on disk. No FTP connection, profile read, grid write, remote directory creation
  or upload occurs in D7c.2. The result retains the prepared paths for the next
  controller stage; closing it discards the in-memory result, not the files.
- A successful local write records the validated remote folder in the existing
  session field (including local autosave). Preserve it when the same kit is
  reopened; clear it when a different kit is actually installed. Session load
  restores its own value; session clear resets it. No session schema change.

Unit coverage: filename collision and fallback, frozen track snapshot and
confirmed replacement, WPT+ duplicate/no-op and malformed file, changed
output before commit, invalid folder/path, symlink rejection, and the session
folder round-trip/reset. Use `cargo test -p foxy-slint --locked` followed by
`cargo build -p foxy-slint --bin foxy-desktop --release --locked` for acceptance.
Native compilation, automated test execution and GUI checks remain owner work.
No Iced, FTP transport or dependency changes. D7c.3 will connect the completed
local output to the shared FTP job and implement grid selection, credentials,
progress, cancellation and retry without re-running WPT+.

## D7c.3 — explicit FTP transfer, progress, report and retry

D7c.2 Linux owner acceptance: all 22 manual checks passed.

- The local preparation result now offers a separate Upload to FTP action
  only for a complete batch. It explicitly warns about remote replacement
  and unencrypted FTP. Closing before that action retains the local files
  but performs no FTP work. Neither enabling FoxyUpload nor opening a kit
  starts an upload. An incomplete local batch is not eligible for transfer.
- Recheck the enabled flag, active kit, direct 10-Tracks directory, remote
  folder and prepared file metadata. Read the existing development keyring
  profile and stage private copies on a background task; do not read credentials
  on the UI thread, copy them into preferences, or log them. Cancelling during
  this task discards its receiver; a late result cannot launch FTP. External
  concurrent edits of source files during staging are not supported.
- Include the opened kit's own reference grid, not a retained embedded session
  grid. Use the exact matching GPX member bytes and basename from 3-Points.zip,
  even if the extracted file is missing. For a legacy kit, re-read its actual
  grid source, require a regular file inside the kit and check its named nodes
  against the opened kit. If the known grid cannot be recovered, fail before
  contacting FTP. If the opened kit has no grid, send only the prepared
  geodata and identify that fact in the report. Never create or replace a
  local GPX in 10-Tracks merely for upload.
- Start the existing shared ftp::Job with the validated profile, frozen
  remote folder and staged paths. Preserve its passive FTP transport, folder
  creation policy, existing grid protection (NLST and SIZE fallback), final
  filenames, byte/size checks and up-to-five-attempt backoff. No new transport,
  dependency version, session format or Iced behavior. An existing remote GPX
  detected by the shared probe is skipped, including one with a different name.
- The in-window modal reports progress by processed file count, elapsed time,
  a bounded redacted FTP journal, confirmed count, skipped grid, errors and
  pending files. Copy log is available. Cancel (including Esc or a main window
  close request during FTP) requests socket shutdown and waits in the modal
  for the terminal report before the user can dismiss it. Other workspace
  commands remain blocked. An exceptional event-loop exit signals cancellation.
- A manual Retry remaining starts a new job using the original frozen profile,
  destination and private file copies. Keep only failed and unattempted items;
  never perform PLT export or WPT+ again, never resend confirmed files, and do
  not silently switch servers or folders. The cumulative report distinguishes
  confirmed files from an existing grid skipped by the transport. Closing
  the result discards the in-memory retry batch and staging copies, not the
  original local files. To change the profile, close the result and configure
  the profile explicitly before starting a new preparation.
- Ordinary FTP replacement is not atomic. After an interrupted DELE/STOR a
  remote file may be incomplete or missing, even though its local source is
  preserved. If grid transmission was interrupted, manually inspect the remote
  GPX before retrying: a pre-existing remote grid is protected, not silently
  deleted. The existing remote-grid probe cannot establish identity/content
  when the server only supports the SIZE fallback; do not change this protocol
  without separate agreement. No local or remote rollback is promised.

Tests added: exact archive GPX bytes and basename with no extracted file;
WPT+ frozen staging and rejection of changed prepared sources; retry selection
including skipped grid, cancellation and startup failure; real loopback FTP
upload of exact WPT/GPX bytes with absent and existing different-named GPX,
and credential-redacted logs. Existing shared transport tests cover socket
cancellation, retry mechanics and final byte counts. Native compilation and
execution, native keyring, and the real test FTP server require owner testing.
Use `cargo test -p foxy-services --features ftp --locked`,
`cargo test -p foxy-slint --locked`, `cargo test -p foxyXplorer --locked`, and
both locked release builds. D7c.4 remains the live integrated acceptance gate.


## D7c.4 — report accounting and integrated acceptance

D7c.3 Linux owner acceptance: all 21 manual checks passed, including live
FTP uploads, missing/existing grid, byte comparison, retry, cancellation,
read-back and Iced regression. The owner noted that two confirmed transfers
out of three batch items were unclear when the grid already existed.

The report now explicitly counts skipped items (zero or one existing GPX).
The original batch includes the optional grid; after an attempt the three
counts reconcile: confirmed + skipped + remaining = original batch size.
Remaining includes both failed and unattempted files. The grid status
explanation is retained. The change is presentation-only; the existing
FTP probe, transfer, progress, and retry selection are unchanged. Existing
unit and loopback tests additionally check both languages, skipped/sent
GPX, no grid, and retry accounting. The user-facing FoxyUpload guide now
covers Slint and corrects outdated Iced cancellation and WPT+ instructions.

Integrated owner checks: verify the counters for a skipped and an uploaded
GPX, repeat after a failed/cancelled batch, confirm restoration of the
session destination and upload preference, and verify that no automatic
upload starts on reopening. On a disposable test account check server
write denial and an inconclusive grid probe: no unknown existing grid is
deliberately replaced. The limited SIZE fallback is unchanged. Check
missing/unavailable native keyring without changing production credentials
or adding a plaintext fallback; if the environment cannot reproduce an
error safely, record it as deferred rather than passing it. Native Windows
and macOS, large HTTPS scopes and production keyring cutover remain later
acceptance gates. Rust tests/builds are to be run by the owner; do not mark
this gate accepted until results are reported.

Owner acceptance of D7c.4 on Linux: 8/8 manual checks passed, including
write denial, inconclusive grid probe and unavailable native keyring.
D7c is accepted; platform-specific acceptance remains deferred as planned.
