import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { listenRequired } from "@/lib/tauriEvents";
import { toast } from "sonner";
import i18n from "i18next";
import { commands, type AudioPolicySnapshot } from "@/bindings";
import { unwrapCommandResult } from "@/lib/commandResult";
import {
  AudioPlaybackCoordinator,
  type AudioPlaybackLease,
  isPlaybackCancelled,
  playbackCancelled,
} from "@/lib/audioPlayback";

const AudioPlaybackContext = createContext<AudioPlaybackCoordinator | null>(
  null,
);

export function AudioPlaybackProvider({
  children,
  coordinator: supplied,
}: {
  children: ReactNode;
  coordinator?: AudioPlaybackCoordinator;
}) {
  const [owned] = useState(
    () =>
      new AudioPlaybackCoordinator({
        // Failure to subscribe must reject playback; the generic best-effort event
        // wrapper intentionally suppresses errors and is unsuitable for admission.
        subscribe: async (update) =>
          listenRequired<AudioPolicySnapshot>(
            "audio-policy-changed",
            ({ payload }) => update(payload),
          ),
        snapshot: () => commands.getAudioPolicy(),
        begin: (intent) =>
          unwrapCommandResult(commands.beginAudioPlayback(intent)),
        end: (intent) => commands.endAudioPlayback(intent),
        releaseFailed: () => {
          toast.error(
            i18n.t("common.audioStopUnconfirmed", {
              defaultValue: "Audio stop could not be confirmed.",
            }),
            {
              action: {
                label: i18n.t("common.stopAudio", {
                  defaultValue: "Stop audio",
                }),
                onClick: () => {
                  void unwrapCommandResult(commands.ttsStop()).catch(() =>
                    toast.error(
                      i18n.t("common.audioStopFailed", {
                        defaultValue:
                          "Audio could not be stopped. Please try again.",
                      }),
                    ),
                  );
                },
              },
            },
          );
        },
      }),
  );
  const coordinator = supplied ?? owned;
  useEffect(() => {
    void coordinator.connect().catch((error) => {
      if (!isPlaybackCancelled(error))
        console.warn("Audio playback setup failed:", error);
    });
    return () => coordinator.dispose();
  }, [coordinator]);
  return (
    <AudioPlaybackContext.Provider value={coordinator}>
      {children}
    </AudioPlaybackContext.Provider>
  );
}

/** One player retains its lease across Reader units, and releases it on every
 * pause/stop/error/reset/unmount. Synthesis uses the same ID and AbortSignal. */
export function useAudioPlayback(onInterrupt: () => void) {
  const coordinator = useContext(AudioPlaybackContext);
  if (!coordinator)
    throw new Error("Audio playback requires its app provider.");
  const current = useRef<AudioPlaybackLease | null>(null);
  const playingAudio = useRef<HTMLAudioElement | null>(null);
  const interrupt = useRef(onInterrupt);
  interrupt.current = onInterrupt;

  const release = useCallback(() => {
    current.current?.release();
    current.current = null;
    playingAudio.current?.pause();
  }, []);
  const request = useCallback(
    (automaticAdmission = true) => {
      let lease = current.current;
      if (!lease || lease.signal.aborted) {
        lease = coordinator.begin(() => {
          if (current.current === lease) {
            current.current = null;
            playingAudio.current?.pause();
            interrupt.current();
          }
        }, automaticAdmission);
        current.current = lease;
      }
      return lease;
    },
    [coordinator],
  );
  const acquire = useCallback(async () => {
    const lease = request();
    try {
      await lease.ready;
      lease.assertActive();
      return lease;
    } catch (error) {
      lease.release();
      if (current.current === lease) current.current = null;
      throw error;
    }
  }, [request]);

  const play = useCallback(
    async (audio: HTMLAudioElement, lease: AudioPlaybackLease) => {
      lease.assertActive();
      playingAudio.current = audio;
      try {
        await audio.play();
      } catch (error) {
        if (lease.signal.aborted) throw playbackCancelled();
        throw error;
      }
      if (lease.signal.aborted) {
        // A late play() fulfillment must not restart stopped audio. If a newer
        // session already owns this same player, leave its valid playback alone.
        if (
          !current.current ||
          current.current.signal.aborted ||
          playingAudio.current !== audio
        )
          audio.pause();
        throw playbackCancelled();
      }
    },
    [],
  );

  const isActive = useCallback(
    () =>
      Boolean(
        current.current?.id !== null &&
        current.current &&
        !current.current.signal.aborted,
      ),
    [],
  );

  useEffect(() => release, [release]);
  return { acquire, request, release, play, isActive };
}
