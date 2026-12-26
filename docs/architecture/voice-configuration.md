# Canonical voice configuration

`AppSettings.tts_voice_selection` is the persisted default voice authority. It is
either `{ "kind": "preset", "preset_id": "..." }`, referring to one entry in
`tts_voice_presets`, or `{ "kind": "configured", "voice": <TtsVoicePreset> }`,
containing a configured voice value. A configured choice does not select or edit
a saved voice. Saved-preset edits immediately affect its selected reference;
there are no copied provider/model/voice/profile/rate fields to synchronize.

The native owner is `src-tauri/src/settings/voice.rs`. It borrows the selected
value for inference and metadata and uses the existing serialized settings
transaction for mutations. A checked, non-persisted index is only a lookup hint;
it cannot select another ID. Startup and mutations prepare it outside hot paths.
Default speech owns one settings snapshot; only explicit request overrides need
a second settings value. Reader prepares a semantic key for the voices actually
used by its document, so parameter changes retire pending/prefetched playback
without stopping it for a rename or an unrelated library addition.

## User and transport operations

- Listen selects saved voices explicitly. Voice Design can tune/preview/save a
  configured default even when the saved library is empty.
- Reader and Story stock catalog choices call `materialize_tts_catalog_voice`.
  It reuses/appends a stock preset and never changes the default selection.
- Authored preset creation still deliberately selects the new voice. Dedicated
  update/delete/select commands use the same selection owner and transaction.
- Model Hub selection prepares through the existing installer/worker owner, then
  commits one canonical target and returns `TtsVoiceSnapshot`. Switching target
  clears incompatible voice/profile state and sanitizes native tuning.
- Asynchronous language recommendations enumerate the exact provider/model. The
  `update_default_tts_voice(expected, input)` native command compares both the
  expected selection and voice value before writing. A later default/tuning edit
  is rejected; unrelated settings and library additions are retained.
- The authenticated public Local API/MCP settings workflow uses
  `/v1/settings/command`, key `tts_voice_selection`, with the generated union as
  its value. Select a saved ID or read the current configured voice and edit that
  value. Existing authored preset CRUD and `/v1/models/tts/select` remain. The
  latter keeps its HTTP success envelope; native clients also receive the exact
  committed voice snapshot without an extra read or wait for a settings event.

## Breaking schema change

The old engine-preference/default-voice/rate commands and flat active/selected
voice fields are removed, including bindings, permissions and published setting
metadata. No compatibility writer or two-way migration remains. Existing saved
presets deserialize as before; obsolete default-selection fields are ignored and
omitted on the next write. A previously stored default that has no new canonical
selection starts with the platform's configured default; choose the saved voice
through Listen to restore that selection. Other settings and saved assets remain.

An empty startup library seeds its configured default as before. Nonempty saved
libraries do not elect their first voice merely because the choice is configured.
Deleting a selected preset repairs a missing reference; deleting its last entry
returns to the platform choice. Removing a configured model/profile affects only
a matching selected value. The Linux platform-default policy can choose an
installed Sherpa pack until an exact catalog model is selected; other configured
input requires an explicit model. This retains the existing platform policy and
is not evidence of Linux runtime acceptance.

Shared voice enumeration remains the Run 72 keyed owner. Independent
preset/catalog/profile/model read-resource lifetimes still require the next slice.
Source tests, mocked-native Chromium, actual System speech and control timing are
separate evidence. Installed Tauri/WebKit, devices, other providers/platforms,
artifact synchronization and physical end-to-end latency remain acceptance gates.
