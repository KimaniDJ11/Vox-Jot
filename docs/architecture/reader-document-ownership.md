# Reader document and audio ownership

The native Reader repository owns its SQLite archive, its 200-document retention
rule and durable content generations. Browser storage contains disposable view,
voice and resume state. Import/open is the only operation that publishes a
usable generation into the app's cached registry.

`read_reader_document` returns the original document fields plus `handle`, an
opaque generation string. Cached opens/recency changes and restart retain the
stored generation. Saving a new extraction creates a new generation in the same
transaction as its document and metadata; rollback leaves the prior generation
usable. Schema-zero native JSON initialization and schema-one upgrade to schema
two are automatic atomic repository initialization, with no second live writer.

The following commands accept the returned handle as `document`, replacing the
old plain `documentId`: page rendering, cache status, audio preparation, unit
synthesis, audiobook export, transforms and transformed-result Listen. The handle is a version reference, not an access
token. Public Local API authorization remains required. `POST /v1/reader/document`
returns the handle; `POST /v1/reader/synthesize-unit` accepts it in `document`.
The source-based public export endpoint opens its document and passes that same
handle internally. There is no plain-ID fallback. MCP's existing authenticated
HTTP transport is unchanged.

Per-unit IPC retains one string argument. The repository resolves it from a
cached immutable index and acquires a bounded use with atomic counters and weak
cancellation flags. It does not open/query the database, discover a path, load a
model, repair a protocol or wait for a blocking lock. Explicit document activation
prepares the generation's cache namespace. One repository-owned background
reconciler scans obsolete namespaces and legacy files outside the document-open
wait and SQLite mutex. Native per-unit cache-directory creation has been removed.

Each audio job pins its generation before entering the blocking executor.
Current and prefetched web renders share their audio policy flag. Weak flags
remain tracked while web playback owns them, even after native rendering ends;
retirement advances the canonical playback revision and stops only a matching
player. Newer unrelated playback remains admitted. A render's actual use remains
held through its worker, temporary output, cache commit and any managed worker
drain fence. Speech execution's retained resource is optional; independent Story
and general API renders supply none and do not acquire Reader claims.

Preparation/alignment, export/encoding and page workers capture their document
claims as well. A dropped waiting future cannot release a still-running blocking
child's input/cache claim. Cancellation is checked before publishing output.
The encoded-export boundary derives its media token from the same document/caller
flag. A scoped observer exists only during background encoding and is stopped on
completion; it never writes the parent flag or affects another export. Staging
and the input claim remain with the actual media worker if its waiting future is
abandoned. Early cancellation starts no encoder; cancellation/process failure
retains the previous export, cleans owned staging after completion and permits a
new request under the still-open document. Successful MP3/M4B publication retains
the existing atomic replacement and codec/metadata rules.
Extraction, page rendering and alignment now use the shared owned-command
supervisor. Extraction/page preserve their existing deadlines and complete
bounded stdout; alignment preserves its existing batch duration with bounded
diagnostic tails. Cancellation stops the owned Unix process group or Windows Job
and reaps its leader before returning. A cancelled extractor is terminal and
never starts Rust fallback extraction. Normal completion observes process exit
without the retired Reader40ms polling loop or detached pipe-reader threads.

Deferred app shutdown closes Reader admission, permanently cancels live content
and extraction generations, and waits for actual uses and admitted removal tasks.
A drain timeout reports a retryable shutdown failure while the actual worker
retains its claim. Failed-removal restoration cannot reopen a closed generation;
shutdown preserves the archive and cache for a normal restart. Other native
providers still have their own cancellation limits; actual
worker drain remains the cleanup boundary.

Reader package preparation belongs to one lazy native `ReaderRuntimes` owner.
Extraction and alignment have independent profile slots. Concurrent callers of
one profile share a job; cancelling one caller preserves a live peer. Last-interest
cancellation permanently stops that job. A new request waits for actual drain
before retrying, without reviving its flag or overlapping its writer. Publication
checks actual live interest after validation as well as the permanent job flag.
Shutdown closes admission and waits for actual preparation, with retryable timeout.

Each candidate has a stable UUID path and a private copy of the existing published,
checksum-verified Python core. Pip installs only in the candidate. Native package
pins drive both installation and exact version/import validation. A hashed pip
report records resolved package provenance. One atomic current/previous pointer
activates the completed receipt; failed preparation preserves the previous usable
generation. Validated activation failures and damaged pointers recover through
validated completed receipts, rather than reinstalling large packages blindly.
Known old/current/previous and process-leased generations survive cleanup. Only
unleased owned obsolete UUID directories are pruned under the filesystem writer.
The actual Unix helper inherits its generation file claim, protecting it even
after the parent lease disappears; Windows owned jobs retain the native use until
reap. Native Windows/Linux acceptance remains separate.

The old shared `.venv`, markers, Homebrew/PATH interpreter selection and direct
alignment pip mutation are removed from Reader's source path. Legacy files are
not consulted or deleted. Every product helper receives a typed prepared lease
or lazy managed resolver. Healthy native cache hits, unavailable originals and
size/type rejection happen before extraction runtime resolution; they cannot
trigger package installation. Preparation is cold work outside recording/unit
speech. Existing bounded process diagnostics/deadlines and document cancellation
still apply; cancelled setup cannot fall through to Rust extraction.

The Align generation also owns a private copy of the canonical pinned Whisper
base alignment files. The bundled native descriptor provides immutable publisher
revision/digests and first-use download size. A preparation-only resumable source
cache survives failed/cancelled generation setup; it is never an executable
selection authority. The candidate's exact model files validate before activation
and its runtime/process claim protects them through actual helper drain. Extract
preparation and ordinary per-unit playback do not acquire this model.

The alignment helper requires an absolute prepared local directory and offline
loading. Model aliases, model-selection environment variables and implicit model/
tokenizer downloads during inference are removed. Existing CPU/int8 and batch
alignment/math remain. Prepare audio returns skipped/succeeded/fallback outcomes,
counts and retryable reasons, verified against actual word sidecars. Missing or
invalid timings remain retryable after WAVs are ready; partial/error alignment
keeps proportional playback. The UI uses the canonical download size and existing
status/keyboard/focus patterns, and obsolete audio contexts cannot publish an
old fallback. The existing helper loads once per explicit preparation batch and
exits; all-cached batches skip it and ordinary per-unit playback never invokes it.
Keeping that bounded batch worker avoids retaining an idle ASR model between
manual actions. Its actual process drain is the model lifetime boundary. Page request ownership is described below; shared physical-resource budgets and
required installed/provider/platform/end-to-end acceptance remain separate work.

Deletion cancels queued opens and all live generations for that document, then
waits outside the repository mutex. Its owned task survives a disconnected
caller. It deletes audio and commits removal only after the uses drain. Pending removal
retains its visible busy control even when another card is selected. The
confirmation can be cancelled before submission; after submission both controls
are disabled until success or a retryable failure. A bounded
30-second drain timeout returns a retryable failure with the document retained;
it does not discard actual worker claims or falsely report deletion. Cleanup or
commit failure retains the stored document. If disposable audio was cleared
before a failed database commit, its namespace is repaired by control work before
new audio is admitted under the still-valid handle. Cached reopen also prepares
an externally cleared namespace through the normal app path.

Content replacement and retention retire only their exact generation. Its
namespace is pruned after drain, while a replacement uses a different directory.
Successful database initialization and explicit library/retirement control notify
one coalescing cleanup owner. It snapshots all persisted canonical generations,
including unopened books, and pins in-process generations before releasing the
SQLite mutex. It then scavenges only obsolete Reader UUID namespaces, old digest
audio/word files and retired native JSON. Restart repeats reconciliation from
SQLite, recovering interrupted replacement/retention cleanup without a second
persistent journal or library. Unknown files/directories and every current
namespace remain untouched. Stable document parent directories remain for safe
concurrent activation; confirmed removal owns full-directory deletion.

The owner waits concurrently for actual retired worker drain, so one busy old
worker does not hold up unrelated garbage cleanup. Transient filesystem/read
failures retry with bounded background backoff; unsafe ancestors or invalid
canonical generations block traversal until a later normal control request.
Cleanup never deletes a library row or reports a failed removal as success.
Closed/dropped repositories stop background admission, and shutdown awaits the
coordinator and actual blocking pass leases. Dropping an async waiter cannot
release an in-flight filesystem pass. Cleanup rejects linked ancestors and does
not follow a linked leaf. Native
helpers and output algorithms remain otherwise unchanged: extraction, reading
units, bounded URLs, word timings, section voices, language/rate, copy, playback
and chaptered WAV/MP3/M4B export. The uncalled flat `export_reader_audio` command,
its duplicate writer and types have been removed; all three formats use the
normal audiobook command.

Web document opens also return an opaque window-owned `visit`, separate from the
durable content handle. `ReaderVisits` owns bounded preparation/export/transform/Listen lanes with
monotonic work and audio-context revisions. It registers the actual batch flag;
context replacement, cancellation, visit close, webview reload/destruction and
app close cancel matching flags through the existing audio policy. Cancel arriving
before admission fences the late command; an old finalizer cannot cancel a newer
lane. The registry retains only weak flags. Provider/encoder workers retain their
existing document claims and staging through actual completion/drain.

Opening first reserves an opaque visit through `reserve_reader_visit`. The web
document session tracks it before calling `read_reader_document(path, visit)`.
This single control reservation is IO-free and precedes document setup, including
reopening the same path. A reservation arriving after teardown is closed without
starting extraction. Closing a known reservation fences late command admission;
the same window cannot deliver it twice, and another window cannot use it.
One flag then travels through queued repository admission, setup, extraction and
publication. A cancelled queued request cannot supersede an independent read.
Publication changes that same visit to the returned durable handle atomically.
The former post-extraction visit creation and window-epoch map are removed.

The controller closes failed/rejected pending opens and replaced/removed visits.
An open attempt or failed removal cancels work without closing the still-displayed
visit, so the prior book remains retryable. Window reload/destruction and app
closure cancel reserved/opening/ready visits. Dropping an opening waiter cancels
its actual blocking work without releasing the worker's repository use early.
Successful publication leaves the ready visit valid after the opening guard ends;
an old finalizer cannot affect a new reservation. Visits remain bounded (16 per
window, 64 total); exceeding the bound reports a retryable error. Closed visit identities do not accumulate and no second opening registry is added.
Page revision fences are bounded separately below.

Per-unit synthesis never enters the visit registry and gains no setup RPC or
await. Admission/control uses cached atomic snapshots, with no blocking control
mutex. Audiobook export uses one typed request containing its work intent.
Authenticated HTTP source opens/exports use the same generation-backed batch
implementation with an independent caller flag and no web visit. Dropping that
opening future cancels its flag; actual network-disconnect delivery and installed
Tauri/WebKit behavior still require their separate acceptance checks.

Text transforms pin the document without requiring its disposable audio cache.
Closing the modal or visit cancels their transport; audio-context changes cancel
only audio work. Apple blocking transforms keep their document until the actual
native call returns. Managed local LLM execution retains it through owned runtime
retirement/reap; failed cleanup retains claims and retries cleanup without replay.
Remote cancellation drops the transport, with no claim that remote compute stopped.
The authenticated HTTP transform uses the same algorithm and independent lifetime.

Transformed-result Listen uses `tts_speak_reader_document` and the selected preset,
rate and language, with the visit's exact flag as native playback cancellation.
Recording, voice/context change, result clear, modal close and document retirement
cancel that flag. The existing speech execution lease retains the document through
actual local/server worker drain. A stale finalizer cannot stop replacement speech.
Generic file-transcript readback still uses independent `tts_speak_reader`; it does
not acquire a Reader visit. The web owner supplies both command intents and
suppresses obsolete results/errors while keeping current failures retryable inline.

Page rendering uses the same native window/visit intent contract, with a keyed
`Page(index)` work kind and an independent revision/stop flag per page. The web
`ReaderDocumentSession` owns one immutable page-cache/pending/error snapshot;
the parent Reader view cancels pending graphics when it becomes hidden. Completed
images survive Page/Text/library switches in the same visit. The child fences
obsolete observer callbacks but does not own cancellation: its development remount
cannot cancel and repeat current native work. Completed requests finish, failed
pages remain visibly retryable, and old completion cannot clear a newer retry.
Audio-context changes preserve unrelated page jobs.

Native page lanes live behind a shared pointer in each visit, outside the fixed
batch snapshots. The page identity map is bounded; existing-page cancellation and
retry update only a tiny slot. Audio controls never clone a document-sized map or
wait for it. Window/visit close, dropped callers and repository retirement cancel
exact work. Actual workers retain document/runtime claims through helper reap.
The original PDF remains required and its size/modified-time footprint must match
the repository generation before/after background rendering. A changed original
requires reopening; this is metadata consistency, not archival/cryptographic file
pinning. Helper result page identity must match the request. Geometry, cached OCR
layout fallback, rendering and highlighting algorithms remain unchanged.

Shared physical-resource budgets, canonical voice resources and required
installed/provider/platform/end-to-end acceptance remain required in the staged
rewrite. Passing source, actual package/import and
document-format checks, temporary SQLite/process fixtures and mocked-native
browser checks does not establish those acceptance gates.
