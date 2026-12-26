# Voice resources

Saved voices and the default voice use the existing native revisioned settings
authority. `SettingsEdits.committedSettings()` exposes only native receipts;
pending preference edits remain a separate UI projection. `useTtsPresets` shares
that committed selection/library across Listen, Reader, Story and Model Hub.
Concurrent refreshes share one settings request. Failed reads retain the last
receipt and expose a retryable error; an actual empty native library replaces it.
There is no frontend preset-list cache or separate list command in these readers.

`SpeechResourceStore` owns the finite `catalog`, `profiles` and `packs` metadata
keys for each webview. Different keys load independently. Views share one actual
invoke per key; invalidation retires its result but retains its slot until that
invoke settles. The replacement reads after drain. Unsubscribed queued/inactive
resources do not invoke. Errors retain usable data, remain independent and support
targeted retry. Empty successful results are distinct from failures. Native profile
descriptors use the generated Rust contract with a finite numeric UI projection.

The connection installs required invalidation listeners before the initial read.
A registration failure becomes visible resource failure with retry and disposes
partial/late listeners. Cold native profile controls notify readers on all exits,
including partial failures. Background reference collection keeps its existing
progress/optimized events. Catalog/storage/artifact events invalidate the relevant
keys; committed provider/model changes invalidate catalog selection metadata.
Focus reconciles active metadata and canonical settings in the background to
recover missed notifications. Existing data stays interactive during refresh.
Separate webviews have their own disposable subscriptions and metadata replicas;
native settings and profile storage remain the app authorities.

Run 72's provider/model voice-enumeration owner retains its bounded actual-invoke
slots, cancellation/invalidation and native resource leases. Run 73's canonical
stock materializer remains native. Runtime/model preparation, synthesis, Reader
chunking/cache/export and the Story render queue are unchanged. Saved Story voices
can render while unrelated voice enumeration is pending. Existing cast choices
are retained when their saved voice disappears: validation and the normal picker
provide explicit repair, with “Voice unavailable” instead of automatic retargeting.
Voice Design also retains the configured clone ID through missing/failed profile
metadata. Profile and voice-conversion selectors wait for a successful resource
receipt before reconciling a missing selection, and require explicit repair rather
than switching to another profile. The voice-conversion first default is chosen
only once per view. Profile failures stay visible inside the clone picker too.

Shared inline status gives each failed resource its own retry while keeping
successful choices visible. Existing navigation, focus/keyboard access, contrast,
and destructive confirmations remain. `FeatureHealthCheck` intentionally performs
fresh native diagnostics rather than using cached presentation metadata. STT/LLM
catalog readers are outside this TTS resource boundary.

All added lifecycle work is cold UI/control metadata. Snapshot reads are cached
and no recording, inference, post-processing, paste or overlay path waits on this
owner. New subscription preparation and focus refresh are background metadata
operations, not synthesis. Source/browser/control timing and real System CLI
speech evidence do not establish installed Tauri/WebKit, physical playback,
other-provider/platform or end-to-end latency acceptance.
