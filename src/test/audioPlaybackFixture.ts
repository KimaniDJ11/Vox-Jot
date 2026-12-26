import type { AudioPolicySnapshot, WebPlaybackIntent } from "@/bindings";
import {
  AudioPlaybackCoordinator,
  type AudioPlaybackBridge,
} from "@/lib/audioPlayback";

/** A revisioned native-process fixture. Media tests still use the real
 * coordinator/hooks; this fixture does not claim native OS audio evidence. */
export function audioPlaybackFixture() {
  let state: AudioPolicySnapshot = {
    revision: 0,
    interruption_epoch: 0,
    recording: false,
    active_session_id: null,
    closed: false,
  };
  let update: ((value: AudioPolicySnapshot) => void) | null = null;
  let nextId = 1;
  let latestRequest = 0;
  let activeRequest = 0;
  let activeSession = 0;
  const ended: number[] = [];
  const started: number[] = [];
  const publish = (patch: Partial<AudioPolicySnapshot>) => {
    state = { ...state, ...patch, revision: state.revision + 1 };
    update?.({ ...state });
    return state;
  };
  const bridge: AudioPlaybackBridge = {
    subscribe: async (callback) => {
      update = callback;
      return () => {
        if (update === callback) update = null;
      };
    },
    snapshot: async () => ({
      policy: { ...state },
      window_epoch: 0,
      request_sequence: latestRequest,
    }),
    begin: async (intent: WebPlaybackIntent) => {
      if (
        intent.window_epoch === 0 &&
        intent.request_sequence === activeRequest &&
        state.active_session_id === activeSession &&
        activeSession !== 0 &&
        !state.closed
      ) {
        return { session_id: activeSession, policy: { ...state } };
      }
      if (state.recording || state.closed)
        throw new Error("Stop recording before playing audio.");
      if (
        intent.window_epoch !== 0 ||
        intent.request_sequence <= latestRequest ||
        intent.interruption_epoch !== state.interruption_epoch
      )
        throw new Error("Audio playback was cancelled or replaced.");
      latestRequest = intent.request_sequence;
      activeRequest = intent.request_sequence;
      const id = nextId++;
      activeSession = id;
      started.push(id);
      publish({ active_session_id: id });
      return { session_id: id, policy: { ...state } };
    },
    end: async (intent) => {
      ended.push(intent.request_sequence);
      latestRequest = Math.max(latestRequest, intent.request_sequence);
      if (
        activeRequest === intent.request_sequence &&
        state.active_session_id === activeSession
      )
        publish({ active_session_id: null });
    },
  };
  const coordinator = new AudioPlaybackCoordinator(bridge);
  return {
    coordinator,
    bridge,
    ended,
    started,
    publish,
    get state() {
      return state;
    },
    record: (interrupt = true) =>
      publish({
        interruption_epoch: state.interruption_epoch + 1,
        recording: true,
        ...(interrupt ? { active_session_id: null } : {}),
      }),
    finishRecording: () => publish({ recording: false }),
    stop: () =>
      publish({
        interruption_epoch: state.interruption_epoch + 1,
        active_session_id: null,
      }),
  };
}

export function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  return { promise, resolve, reject };
}
