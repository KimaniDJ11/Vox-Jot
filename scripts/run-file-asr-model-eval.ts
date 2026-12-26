#!/usr/bin/env bun
/**
 * Evaluate owned File ASR providers on the checked-in samples.
 *
 * This intentionally stays outside live dictation. It calls the same Python
 * owned PCM contract used by file transcription and writes a stable JSON/Markdown report.
 */

import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { basename, dirname, extname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const PROJECT_ROOT = resolve(__dirname, "..");
const MODEL_ROOT = resolve(
  process.env.HOME ?? "",
  "Library/Application Support/com.iriedinamik.voxjot/models/speech-analysis",
);
const STT_MODEL_ROOT = resolve(
  process.env.HOME ?? "",
  "Library/Application Support/com.iriedinamik.voxjot/models/stt",
);
const APP_SUPPORT = resolve(
  process.env.HOME ?? "",
  "Library/Application Support/com.iriedinamik.voxjot",
);
const MLX_ADAPTER = resolve(
  PROJECT_ROOT,
  "src-tauri/resources/python/vox_jot_mlx",
);
const MLX_PROTOCOL = JSON.parse(
  readFileSync(resolve(MLX_ADAPTER, "protocol.json"), "utf-8"),
);
const MLX_AUDIO_PYTHON = resolve(
  APP_SUPPORT,
  "mlx-stt-runtime",
  MLX_PROTOCOL.adapter_version,
  "environment/bin/python",
);
const GEMMA_ADAPTER = resolve(
  PROJECT_ROOT,
  "src-tauri/resources/python/vox_jot_gemma",
);
const GEMMA_PROTOCOL = JSON.parse(
  readFileSync(resolve(GEMMA_ADAPTER, "protocol.json"), "utf-8"),
);
const GEMMA_AUDIO_PYTHON = resolve(
  APP_SUPPORT,
  "gemma-audio-runtime",
  GEMMA_PROTOCOL.adapter_version,
  "environment/bin/python",
);
const TRANSFORMERS_ASR_ADAPTER = resolve(
  PROJECT_ROOT,
  "src-tauri/resources/python/vox_jot_transformers_asr",
);
const TRANSFORMERS_ASR_PROTOCOL = JSON.parse(
  readFileSync(resolve(TRANSFORMERS_ASR_ADAPTER, "protocol.json"), "utf-8"),
);
const TRANSFORMERS_ASR_IDS = new Set<string>(
  TRANSFORMERS_ASR_PROTOCOL.models.map((model: { id: string }) => model.id),
);
const TRANSFORMERS_ASR_PYTHON = resolve(
  APP_SUPPORT,
  "transformers-asr-runtime",
  TRANSFORMERS_ASR_PROTOCOL.adapter_version,
  "environment/bin/python",
);
const WHISPERX_ADAPTER = resolve(
  PROJECT_ROOT,
  "src-tauri/resources/python/vox_jot_whisperx",
);
const WHISPERX_PROTOCOL = JSON.parse(
  readFileSync(resolve(WHISPERX_ADAPTER, "protocol.json"), "utf-8"),
);
const WHISPERX_IDS = new Set<string>(
  WHISPERX_PROTOCOL.models.map((model: { id: string }) => model.id),
);
const WHISPERX_PYTHON = resolve(
  APP_SUPPORT,
  "whisperx-runtime",
  WHISPERX_PROTOCOL.adapter_version,
  "environment/bin/python",
);
const REFERENCE =
  "This is a file transcription test for Vox Jot. One, two, three, four, five.";

interface Config {
  models: string[];
  samplePaths: string[];
  outputDir: string;
  diagnosticCoreRoot?: string;
}

interface ModelSpec {
  id: string;
  label: string;
}

const MLX_ASR_MODEL_IDS = new Set([
  "mlx-qwen3-asr-0.6b",
  "mlx-qwen3-asr",
  "mlx-fireredasr2-aed",
  "mlx-vibevoice-asr-bf16",
  "mlx-nemotron-asr-streaming-0.6b",
  "mlx-mega-asr",
]);

const MLX_SHARED_PATHS: Record<string, string> = {
  "mlx-qwen3-asr-0.6b": "MLX/mlx-community/Qwen3-ASR-0.6B-8bit",
  "mlx-qwen3-asr": "MLX/mlx-community/Qwen3-ASR-1.7B-8bit",
  "mlx-fireredasr2-aed": "MLX/mlx-community/FireRedASR2-AED-mlx",
  "mlx-vibevoice-asr-bf16": "MLX/mlx-community/VibeVoice-ASR-bf16",
  "mlx-nemotron-asr-streaming-0.6b":
    "MLX/mlx-community/nemotron-3.5-asr-streaming-0.6b",
  "mlx-mega-asr": "MLX/mlx-community/Mega-ASR-8bit",
};

const GEMMA_ASR_MODEL_IDS = new Set([
  "gemma4-e2b-audio",
  "gemma4-e2b-audio-mlx",
  "gemma4-e4b-audio",
]);

interface ModelResult {
  model_id: string;
  label: string;
  status: "tested" | "skipped" | "failed";
  attempts: number;
  sample_count?: number;
  exact_matches?: number;
  text?: string;
  wer?: number;
  exact_match?: boolean;
  latency_ms?: number;
  real_time_factor?: number;
  speed_factor?: number;
  device?: string;
  reason?: string;
  samples?: SampleResult[];
}

interface SampleResult {
  sample_id: string;
  sample_path: string;
  sample_16k_path: string;
  status: "tested" | "failed";
  attempts: number;
  text?: string;
  wer?: number;
  exact_match?: boolean;
  latency_ms?: number;
  real_time_factor?: number;
  speed_factor?: number;
  device?: string;
  reason?: string;
}

const MODELS: ModelSpec[] = [
  {
    id: "current_dictation_engine",
    label: "Current Dictation Engine",
  },
  {
    id: "granite-speech-4-1-2b",
    label: "Granite Speech 4.1 2B",
  },
  {
    id: "cohere-transcribe-03-2026",
    label: "Cohere Transcribe 03-2026",
  },
  {
    id: "higgs-audio-v3-stt",
    label: "Higgs Audio v3 STT",
  },
  {
    id: "mlx-qwen3-asr-0.6b",
    label: "Qwen3 ASR 0.6B (MLX)",
  },
  {
    id: "mlx-qwen3-asr",
    label: "Qwen3 ASR 1.7B (MLX)",
  },
  {
    id: "mlx-fireredasr2-aed",
    label: "FireRedASR2 AED (MLX)",
  },
  {
    id: "mlx-vibevoice-asr-bf16",
    label: "VibeVoice ASR 9B (MLX)",
  },
  {
    id: "mlx-nemotron-asr-streaming-0.6b",
    label: "Nemotron 3.5 ASR Streaming 0.6B (MLX)",
  },
  {
    id: "mlx-mega-asr",
    label: "Mega-ASR 8-bit (MLX)",
  },
  {
    id: "gemma4-e2b-audio-mlx",
    label: "Gemma 4 E2B Audio 4-bit (MLX)",
  },
  {
    id: "gemma4-e2b-audio",
    label: "Gemma 4 E2B Audio",
  },
  {
    id: "gemma4-e4b-audio",
    label: "Gemma 4 E4B Audio",
  },
  {
    id: "whisper-diarization",
    label: "Whisper Diarization",
  },
];

function parseArgs(): Config {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) {
    console.log(
      "Usage: bun scripts/run-file-asr-model-eval.ts [--models canonical-id,...] [--sample file | --samples-dir directory] [--output-dir directory] [--diagnostic-core-root verified-core]",
    );
    process.exit(0);
  }
  const supported = new Set([
    "--models",
    "--sample",
    "--samples-dir",
    "--output-dir",
    "--diagnostic-core-root",
  ]);
  const values = new Map<string, string>();
  for (let index = 0; index < args.length; index += 2) {
    const flag = args[index],
      value = args[index + 1];
    if (
      !supported.has(flag) ||
      !value ||
      value.startsWith("--") ||
      values.has(flag)
    ) {
      throw new Error(
        `Unknown, duplicate or incomplete option: ${flag}. Use --help.`,
      );
    }
    values.set(flag, value);
  }
  if (values.has("--sample") && values.has("--samples-dir"))
    throw new Error("Choose --sample or --samples-dir.");
  const get = (flag: string, fallback: string): string =>
    values.get(flag) ?? fallback;
  const models = get("--models", "")
    .split(",")
    .map((model) => model.trim())
    .filter(Boolean);
  const known = new Set(MODELS.map((model) => model.id));
  if (models.some((model) => !known.has(model)))
    throw new Error("Use a canonical File ASR model ID.");
  const sampleArg = get("--sample", "");
  return {
    models,
    samplePaths: sampleArg
      ? [resolve(PROJECT_ROOT, sampleArg)]
      : discoverSamplePaths(
          get(
            "--samples-dir",
            resolve(PROJECT_ROOT, "test-data/file-transcription-samples"),
          ),
        ),
    outputDir: get(
      "--output-dir",
      resolve(PROJECT_ROOT, "output/file-asr-model-eval"),
    ),
    diagnosticCoreRoot: get("--diagnostic-core-root", "") || undefined,
  };
}

function discoverSamplePaths(samplesDir: string): string[] {
  const allowed = new Set([".wav", ".mp3", ".m4a", ".mp4"]);
  return readdirSync(samplesDir)
    .filter((entry) => entry.startsWith("sample_"))
    .filter((entry) => allowed.has(extname(entry).toLowerCase()))
    .sort()
    .map((entry) => resolve(samplesDir, entry));
}

function selectedModels(config: Config): ModelSpec[] {
  if (config.models.length === 0) return MODELS;
  const requested = new Set(config.models);
  return MODELS.filter((model) => requested.has(model.id));
}

function normalizeText(value: string): string {
  return value
    .toLowerCase()
    .replace(/[^a-z0-9\s]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

function editDistance(left: string[], right: string[]): number {
  const previous = Array.from({ length: right.length + 1 }, (_, i) => i);
  const current = Array.from({ length: right.length + 1 }, () => 0);
  for (let i = 1; i <= left.length; i += 1) {
    current[0] = i;
    for (let j = 1; j <= right.length; j += 1) {
      const cost = left[i - 1] === right[j - 1] ? 0 : 1;
      current[j] = Math.min(
        previous[j] + 1,
        current[j - 1] + 1,
        previous[j - 1] + cost,
      );
    }
    for (let j = 0; j < previous.length; j += 1) previous[j] = current[j];
  }
  return previous[right.length];
}

function wordErrorRate(reference: string, hypothesis: string): number {
  const referenceWords = normalizeText(reference).split(" ").filter(Boolean);
  const hypothesisWords = normalizeText(hypothesis).split(" ").filter(Boolean);
  if (referenceWords.length === 0) return hypothesisWords.length === 0 ? 0 : 1;
  return editDistance(referenceWords, hypothesisWords) / referenceWords.length;
}

function safeSegment(value: string): string {
  return value.replace(/[^a-z0-9._-]+/gi, "_").replace(/^_+|_+$/g, "");
}

function ensure16kSample(samplePath: string, outputRoot: string): string {
  const samplesDir = resolve(outputRoot, "samples-16k");
  mkdirSync(samplesDir, { recursive: true });
  const wav16k = resolve(
    samplesDir,
    `${safeSegment(basename(samplePath))}.wav`,
  );
  execFileSync(
    "ffmpeg",
    [
      "-y",
      "-hide_banner",
      "-loglevel",
      "error",
      "-i",
      samplePath,
      "-ac",
      "1",
      "-ar",
      "16000",
      "-c:a",
      "pcm_s16le",
      wav16k,
    ],
    { cwd: PROJECT_ROOT, stdio: "inherit" },
  );
  return wav16k;
}

function sampleDurationMs(samplePath: string): number {
  const output = execFileSync(
    "ffprobe",
    [
      "-v",
      "error",
      "-show_entries",
      "format=duration",
      "-of",
      "default=noprint_wrappers=1:nokey=1",
      samplePath,
    ],
    { cwd: PROJECT_ROOT, encoding: "utf-8" },
  );
  return Math.round(Number.parseFloat(output.trim()) * 1000);
}

function modelDownloaded(modelId: string): boolean {
  const path = resolve(MODEL_ROOT, modelId);
  if (modelId === "higgs-audio-v3-stt")
    return modelSnapshotReady(
      resolve(STT_MODEL_ROOT, "Higgs/bosonai/higgs-audio-v3-stt"),
    );
  if (modelSnapshotReady(path)) return true;

  const sttPath = MLX_SHARED_PATHS[modelId];
  if (sttPath)
    return modelSnapshotReady(
      resolve(STT_MODEL_ROOT, sttPath),
      true,
      modelId === "mlx-fireredasr2-aed"
        ? [
            "cmvn.json",
            "config.json",
            "dict.txt",
            "model.safetensors",
            "train_bpe1000.model",
          ]
        : ["config.json"],
    );

  const sttOtherPaths: Record<string, string> = {
    "gemma4-e2b-audio-mlx": "GemmaMLX/mlx-community/gemma-4-e2b-it-4bit",
    "gemma4-e2b-audio": "Gemma/google/gemma-4-E2B-it",
    "gemma4-e4b-audio": "Gemma/google/gemma-4-E4B-it",
  };
  const otherPath = sttOtherPaths[modelId];
  return otherPath
    ? modelSnapshotReady(resolve(STT_MODEL_ROOT, otherPath), true)
    : false;
}

function modelSnapshotReady(
  path: string,
  requireWeights = false,
  requiredFiles = ["config.json"],
): boolean {
  if (!existsSync(path)) return false;
  if (requiredFiles.every((file) => existsSync(resolve(path, file)))) {
    if (existsSync(resolve(path, "model.safetensors"))) return true;
    if (
      existsSync(resolve(path, "model.safetensors.index.json")) &&
      readdirSync(path).some(
        (name) => name.startsWith("model-") && name.endsWith(".safetensors"),
      )
    ) {
      return true;
    }
  }
  if (requireWeights) return false;
  return existsSync(path);
}

function runOwnedPcmBatch(
  model: ModelSpec,
  samples: string[],
  diagnosticCoreRoot?: string,
): ModelResult[] {
  const source = resolve(
    TRANSFORMERS_ASR_IDS.has(model.id) || WHISPERX_IDS.has(model.id)
      ? MODEL_ROOT
      : STT_MODEL_ROOT,
    TRANSFORMERS_ASR_IDS.has(model.id) || WHISPERX_IDS.has(model.id)
      ? model.id
      : MLX_ASR_MODEL_IDS.has(model.id)
        ? MLX_SHARED_PATHS[model.id]
        : model.id === "higgs-audio-v3-stt"
          ? "Higgs/bosonai/higgs-audio-v3-stt"
          : model.id === "gemma4-e2b-audio-mlx"
            ? "GemmaMLX/mlx-community/gemma-4-e2b-it-4bit"
            : model.id === "gemma4-e2b-audio"
              ? "Gemma/google/gemma-4-E2B-it"
              : "Gemma/google/gemma-4-E4B-it",
  );
  const parent = resolve(APP_SUPPORT, "models/tts/runtime/macos-aarch64");
  const roots = diagnosticCoreRoot
    ? [resolve(diagnosticCoreRoot)]
    : existsSync(parent)
      ? [parent, ...readdirSync(parent).map((name) => resolve(parent, name))]
      : [];
  const expectedCore = readFileSync(
    resolve(PROJECT_ROOT, "speech-runtime/protocol.json"),
    "utf-8",
  );
  const core = roots.find(
    (root) =>
      existsSync(resolve(root, "protocol.json")) &&
      existsSync(resolve(root, ".python/bin/python3")) &&
      JSON.stringify(
        JSON.parse(readFileSync(resolve(root, "protocol.json"), "utf-8")),
      ) === JSON.stringify(JSON.parse(expectedCore)),
  );
  const failed = (reason: string) =>
    samples.map(() => ({
      model_id: model.id,
      label: model.label,
      status: "failed" as const,
      attempts: 1,
      reason,
    }));
  const python = WHISPERX_IDS.has(model.id)
    ? WHISPERX_PYTHON
    : TRANSFORMERS_ASR_IDS.has(model.id)
      ? TRANSFORMERS_ASR_PYTHON
      : MLX_ASR_MODEL_IDS.has(model.id)
        ? MLX_AUDIO_PYTHON
        : model.id === "higgs-audio-v3-stt"
          ? resolve(
              APP_SUPPORT,
              "higgs-audio-runtime/2026.10.13.1/environment/bin/python",
            )
          : GEMMA_AUDIO_PYTHON;
  if (!core || !existsSync(python))
    return failed(
      "Prepare the owned STT environment and Python core through Vox Jot Model Hub first.",
    );
  if (TRANSFORMERS_ASR_IDS.has(model.id) || WHISPERX_IDS.has(model.id)) {
    const adapter = WHISPERX_IDS.has(model.id)
      ? WHISPERX_ADAPTER
      : TRANSFORMERS_ASR_ADAPTER;
    const protocol = WHISPERX_IDS.has(model.id)
      ? WHISPERX_PROTOCOL
      : TRANSFORMERS_ASR_PROTOCOL;
    try {
      const receipt = JSON.parse(
        readFileSync(
          resolve(dirname(dirname(python)), "prepared.json"),
          "utf-8",
        ),
      );
      const requirementsHash = createHash("sha256")
        .update(readFileSync(resolve(adapter, "requirements.txt")))
        .digest("hex");
      if (
        receipt.adapter_version !== protocol.adapter_version ||
        receipt.requirements_sha256 !== requirementsHash ||
        receipt.core_root !== core ||
        receipt.core_version !== JSON.parse(expectedCore).adapter_version
      )
        return failed(
          "The owned ASR environment receipt does not match the selected core/profile.",
        );
    } catch {
      return failed(
        "Prepare the owned ASR environment through Model Hub; its receipt is unavailable.",
      );
    }
  }
  const result = spawnSync(
    python,
    [
      "-m",
      WHISPERX_IDS.has(model.id)
        ? "vox_jot_whisperx.client"
        : TRANSFORMERS_ASR_IDS.has(model.id)
          ? "vox_jot_transformers_asr.client"
          : MLX_ASR_MODEL_IDS.has(model.id)
            ? "vox_jot_mlx.client"
            : model.id === "higgs-audio-v3-stt"
              ? "vox_jot_higgs.client"
              : "vox_jot_gemma.client",
      "--core",
      core,
      "--model",
      source,
      "--backend",
      TRANSFORMERS_ASR_IDS.has(model.id) || WHISPERX_IDS.has(model.id)
        ? model.id
        : MLX_ASR_MODEL_IDS.has(model.id)
          ? "mlx"
          : model.id === "gemma4-e2b-audio-mlx"
            ? "mlx-vlm"
            : "transformers",
      "--audio",
      ...samples,
    ],
    {
      cwd: resolve(PROJECT_ROOT, "src-tauri/resources/python"),
      encoding: "utf-8",
      timeout: 300_000 * (samples.length + 1),
      maxBuffer: 10 * 1024 * 1024,
    },
  );
  if (result.status !== 0)
    return failed(
      result.stderr.trim() ||
        result.stdout.trim() ||
        "Owned STT diagnostic failed.",
    );
  try {
    const payload = JSON.parse(result.stdout) as {
      ok: boolean;
      samples: {
        ok: boolean;
        text: string;
        latency_ms: number;
        device: string;
      }[];
    };
    if (!payload.ok || payload.samples.length !== samples.length)
      return failed("Owned STT diagnostic did not confirm every sample.");
    return payload.samples.map((sample) => ({
      model_id: model.id,
      label: model.label,
      status: sample.ok ? "tested" : "failed",
      attempts: 1,
      text: sample.text,
      wer: wordErrorRate(REFERENCE, sample.text),
      exact_match: normalizeText(REFERENCE) === normalizeText(sample.text),
      latency_ms: Math.round(sample.latency_ms),
      device: sample.device,
    }));
  } catch (error) {
    return failed(error instanceof Error ? error.message : String(error));
  }
}

function evaluateModel(
  model: ModelSpec,
  samples: { samplePath: string; sample16k: string; durationMs: number }[],
  diagnosticCoreRoot?: string,
): ModelResult {
  if (model.id === "current_dictation_engine") {
    return {
      model_id: model.id,
      label: model.label,
      status: "skipped",
      attempts: 0,
      reason:
        "Current Dictation Engine requires the in-app TranscriptionManager; use the STT spelling benchmark for that selected model.",
    };
  }

  if (!modelDownloaded(model.id)) {
    return {
      model_id: model.id,
      label: model.label,
      status: "skipped",
      attempts: 0,
      reason: `model weights are not downloaded at ${resolve(MODEL_ROOT, model.id)}`,
    };
  }

  const ownedResults = runOwnedPcmBatch(
    model,
    samples.map((sample) => sample.sample16k),
    diagnosticCoreRoot,
  );
  const sampleResults: SampleResult[] = [];
  for (const [index, sample] of samples.entries()) {
    const sampleResult = ownedResults[index];
    if (sampleResult?.latency_ms !== undefined) {
      sampleResult.real_time_factor =
        sample.durationMs > 0
          ? sampleResult.latency_ms / sample.durationMs
          : undefined;
      sampleResult.speed_factor =
        sampleResult.latency_ms > 0
          ? sample.durationMs / sampleResult.latency_ms
          : undefined;
    }
    sampleResults.push({
      sample_id: basename(sample.samplePath),
      sample_path: sample.samplePath,
      sample_16k_path: sample.sample16k,
      status: sampleResult?.status === "tested" ? "tested" : "failed",
      attempts: sampleResult?.attempts ?? 0,
      text: sampleResult?.text,
      wer: sampleResult?.wer,
      exact_match: sampleResult?.exact_match,
      latency_ms: sampleResult?.latency_ms,
      real_time_factor: sampleResult?.real_time_factor,
      speed_factor: sampleResult?.speed_factor,
      device: sampleResult?.device,
      reason: sampleResult?.reason,
    });
  }

  const failed = sampleResults.find((sample) => sample.status === "failed");
  if (failed) {
    return {
      model_id: model.id,
      label: model.label,
      status: "failed",
      attempts: sampleResults.reduce((sum, sample) => sum + sample.attempts, 0),
      sample_count: sampleResults.length,
      reason: failed.reason ?? `${failed.sample_id} failed`,
      samples: sampleResults,
    };
  }

  const tested = sampleResults.filter(
    (
      sample,
    ): sample is SampleResult & {
      wer: number;
      exact_match: boolean;
      latency_ms: number;
      real_time_factor: number;
    } =>
      sample.wer !== undefined &&
      sample.exact_match !== undefined &&
      sample.latency_ms !== undefined &&
      sample.real_time_factor !== undefined,
  );
  if (tested.length === 0) {
    return {
      model_id: model.id,
      label: model.label,
      status: "failed",
      attempts: 0,
      reason: "The owned provider returned no successful samples.",
      samples: sampleResults,
    };
  }
  const latency = tested
    .map((sample) => sample.latency_ms)
    .sort((a, b) => a - b);
  const rtf = tested
    .map((sample) => sample.real_time_factor)
    .sort((a, b) => a - b);
  const wer =
    tested.reduce((sum, sample) => sum + sample.wer, 0) / tested.length;
  return {
    model_id: model.id,
    label: model.label,
    status: "tested",
    attempts: sampleResults.reduce((sum, sample) => sum + sample.attempts, 0),
    sample_count: tested.length,
    exact_matches: tested.filter((sample) => sample.exact_match).length,
    text: tested
      .map((sample) => `${sample.sample_id}: ${sample.text}`)
      .join("\n"),
    wer,
    exact_match: tested.every((sample) => sample.exact_match),
    latency_ms: percentile(latency, 0.5),
    real_time_factor: percentile(rtf, 0.5),
    speed_factor:
      percentile(rtf, 0.5) > 0 ? 1 / percentile(rtf, 0.5) : undefined,
    device: tested.find((sample) => sample.device)?.device,
    samples: sampleResults,
  };
}

function percentile(sorted: number[], q: number): number {
  if (sorted.length === 0) return 0;
  const index = Math.round((sorted.length - 1) * q);
  return sorted[Math.min(sorted.length - 1, Math.max(0, index))];
}

function buildMarkdown(results: ModelResult[]): string {
  const lines = [
    "# File ASR Model Evaluation",
    "",
    `Reference: ${REFERENCE}`,
    "",
    "| Model | Status | Exact | WER | Latency | Speed | Device | Notes |",
    "| --- | --- | ---: | ---: | ---: | ---: | --- | --- |",
  ];
  for (const result of results) {
    lines.push(
      [
        result.label,
        result.status,
        result.exact_matches !== undefined && result.sample_count !== undefined
          ? `${result.exact_matches}/${result.sample_count}`
          : result.exact_match === undefined
            ? "n/a"
            : result.exact_match
              ? "yes"
              : "no",
        result.wer === undefined ? "n/a" : result.wer.toFixed(3),
        result.latency_ms === undefined ? "n/a" : `${result.latency_ms} ms`,
        result.speed_factor === undefined
          ? "n/a"
          : `${result.speed_factor.toFixed(2)}x`,
        result.device ?? "n/a",
        result.reason ??
          (result.status === "tested"
            ? `completed ${result.sample_count ?? 0} samples`
            : ""),
      ]
        .join(" | ")
        .replace(/^/, "| ")
        .replace(/$/, " |"),
    );
  }
  return `${lines.join("\n")}\n`;
}

function main() {
  const config = parseArgs();
  if (config.samplePaths.length === 0) {
    throw new Error("No File ASR samples found.");
  }
  for (const samplePath of config.samplePaths) {
    if (!existsSync(samplePath)) {
      throw new Error(`Sample file not found: ${samplePath}`);
    }
  }
  mkdirSync(config.outputDir, { recursive: true });
  const timestamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
  const outputRoot = resolve(config.outputDir, timestamp);
  const latestRoot = resolve(config.outputDir, "latest");
  mkdirSync(outputRoot, { recursive: true });

  const samples = config.samplePaths.map((samplePath) => {
    const sample16k = ensure16kSample(samplePath, outputRoot);
    return { samplePath, sample16k, durationMs: sampleDurationMs(sample16k) };
  });
  const results = selectedModels(config).map((model) =>
    evaluateModel(model, samples, config.diagnosticCoreRoot),
  );
  const report = {
    generated_at: new Date().toISOString(),
    methodology_version: "2.0.0",
    evidence_tier: "diagnostic",
    ranking_eligible: false,
    diagnostic_core_override: config.diagnosticCoreRoot ?? null,
    ranking_blocker:
      "The committed samples cover container formats but not the required long-form meeting, technical, and multilingual domains.",
    sample_paths: config.samplePaths,
    sample_count: samples.length,
    samples,
    reference: REFERENCE,
    model_root: MODEL_ROOT,
    results,
  };
  const markdown = buildMarkdown(results);

  writeFileSync(
    resolve(outputRoot, "file-asr-summary.json"),
    `${JSON.stringify(report, null, 2)}\n`,
  );
  writeFileSync(resolve(outputRoot, "file-asr-summary.md"), markdown);

  rmSync(latestRoot, { recursive: true, force: true });
  mkdirSync(latestRoot, { recursive: true });
  writeFileSync(
    resolve(latestRoot, "file-asr-summary.json"),
    `${JSON.stringify(report, null, 2)}\n`,
  );
  writeFileSync(resolve(latestRoot, "file-asr-summary.md"), markdown);

  console.log(markdown);
  console.log(`Summary written to ${outputRoot}`);
  process.exitCode = results.some((result) => result.status !== "tested")
    ? 1
    : 0;
}

main();
