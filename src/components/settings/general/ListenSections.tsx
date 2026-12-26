import React from "react";
import { useTranslation } from "react-i18next";
import { SettingsGroup } from "@/components/ui/SettingsGroup";
import { VoiceInventoryStatus } from "./listen/VoiceInventoryStatus";
import { SpeechResourceStatus } from "./listen/SpeechResourceStatus";
import {
  useListenSpeechState,
  type ListenSpeechState,
} from "./listen/useListenSpeechState";
import { SavedVoiceProfilesSection } from "./listen/sections/SavedVoiceProfilesSection";
import { VoiceArchitectSection } from "./listen/sections/VoiceArchitectSection";
import { EngineLibraryPanel } from "./listen/sections/EngineLibraryPanel";
import { VoiceCloningSection } from "./listen/sections/VoiceCloningSection";
import { AutoReadbackPanel } from "./listen/sections/AutoReadbackPanel";
import { VoiceChangerSection } from "./listen/sections/VoiceChangerSection";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import type { ModelHubControlState } from "@/components/model-hub/modelHubControls";

function ListenVoiceInventoryStatus({ speech }: { speech: ListenSpeechState }) {
  return (
    <>
      <SpeechResourceStatus issues={speech.resourceIssues} />
      <VoiceInventoryStatus
        models={speech.voiceInventoryModels}
        errors={speech.voiceInventory.errorsByModelKey}
        onRetry={speech.voiceInventory.retryFailed}
      />
    </>
  );
}

export const MyVoicesSection: React.FC<{
  showGroupTitle?: boolean;
}> = ({ showGroupTitle = true }) => {
  const speech = useListenSpeechState();
  return (
    <>
      <ListenVoiceInventoryStatus speech={speech} />
      <SavedVoiceProfilesSection speech={speech} showTitle={showGroupTitle} />
    </>
  );
};

export const VoicesSection: React.FC<{
  showGroupTitle?: boolean;
}> = ({ showGroupTitle = true }) => {
  const { t } = useTranslation();
  const [view, setView] = React.useState<"profiles" | "voice-changer">(
    "profiles",
  );
  const speech = useListenSpeechState();
  const content = (
    <div className="space-y-7">
      <ListenVoiceInventoryStatus speech={speech} />
      <SegmentedControl<"profiles" | "voice-changer">
        value={view}
        onChange={setView}
        layoutId="listen-voices-tool-toggle"
        ariaLabel={t("listen.voices.viewAriaLabel", {
          defaultValue: "Voices view",
        })}
        items={[
          {
            value: "profiles",
            label: t("listen.voices.profiles", { defaultValue: "Profiles" }),
          },
          {
            value: "voice-changer",
            label: t("listen.voiceChanger.title", {
              defaultValue: "Voice Changer",
            }),
          },
        ]}
      />

      {view === "profiles" ? (
        <div className="space-y-4">
          <SavedVoiceProfilesSection speech={speech} showTitle={false} />
        </div>
      ) : (
        <VoiceChangerSection speech={speech} showTitle={false} />
      )}
    </div>
  );

  if (!showGroupTitle) {
    return content;
  }

  return (
    <SettingsGroup
      title={t("appSections.sections.myVoicesTitle", {
        defaultValue: "Voices",
      })}
    >
      {content}
    </SettingsGroup>
  );
};

export const VoiceDesignSection: React.FC<{
  showGroupTitle?: boolean;
}> = ({ showGroupTitle = true }) => {
  const speech = useListenSpeechState();
  return (
    <>
      <ListenVoiceInventoryStatus speech={speech} />
      <VoiceArchitectSection speech={speech} showTitle={showGroupTitle} />
    </>
  );
};

export const EngineLibrarySection: React.FC<{
  showGroupTitle?: boolean;
  titleActionTargetId?: string;
  showActiveModelBanner?: boolean;
  hubSearchQuery?: string;
  modelHubControls?: ModelHubControlState;
  hubFilterLabels?: boolean;
}> = ({
  showGroupTitle = true,
  titleActionTargetId,
  showActiveModelBanner = true,
  hubSearchQuery,
  modelHubControls,
  hubFilterLabels,
}) => {
  const speech = useListenSpeechState();
  return (
    <>
      <ListenVoiceInventoryStatus speech={speech} />
      <EngineLibraryPanel
        speech={speech}
        showTitle={showGroupTitle}
        titleActionTargetId={titleActionTargetId}
        showActiveModelBanner={showActiveModelBanner}
        hubSearchQuery={hubSearchQuery}
        modelHubControls={modelHubControls}
        hubFilterLabels={hubFilterLabels}
      />
    </>
  );
};

export const ListenVoiceCloningSection: React.FC<{
  showGroupTitle?: boolean;
}> = ({ showGroupTitle = true }) => {
  const speech = useListenSpeechState();
  return (
    <>
      <ListenVoiceInventoryStatus speech={speech} />
      <VoiceCloningSection speech={speech} showTitle={showGroupTitle} />
    </>
  );
};

export const ListenVoiceChangerSection: React.FC<{
  showGroupTitle?: boolean;
}> = ({ showGroupTitle = true }) => {
  const speech = useListenSpeechState();
  return (
    <>
      <ListenVoiceInventoryStatus speech={speech} />
      <VoiceChangerSection speech={speech} showTitle={showGroupTitle} />
    </>
  );
};

export const AutoReadbackSection: React.FC<{
  showGroupTitle?: boolean;
}> = ({ showGroupTitle = true }) => {
  const speech = useListenSpeechState();
  return (
    <>
      <ListenVoiceInventoryStatus speech={speech} />
      <AutoReadbackPanel speech={speech} showTitle={showGroupTitle} />
    </>
  );
};
