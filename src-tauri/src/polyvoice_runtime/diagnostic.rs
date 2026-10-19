//! Source diagnostics run the actual native owner without starting Tauri.
use super::*;
use clap::Parser;

#[derive(Parser)]
#[command(about = "Exercise Vox Jot's native Polyvoice owner; diagnostic evidence only")]
struct Options {
    #[arg(long)]
    model_dir: PathBuf,
    #[arg(long)]
    audio: PathBuf,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=10))]
    runs: u8,
}

pub fn main() -> Result<(), String> {
    let options = Options::parse();
    let mut reader = hound::WavReader::open(&options.audio).map_err(|error| error.to_string())?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.sample_rate != 16_000
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || reader.duration() as usize > MAX_PCM_SAMPLES
    {
        return Err(
            "Native speaker diagnostics require mono 16 kHz PCM16 WAV up to two hours.".into(),
        );
    }
    let audio = reader
        .samples::<i16>()
        .map(|sample| sample.map(|sample| sample as f32 / 32768.0))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let owner = PolyvoiceRuntime::default();
    let mut elapsed_ms = Vec::new();
    let mut turns = Vec::new();
    for _ in 0..options.runs {
        let started = Instant::now();
        let next = owner.diarize(&audio, &Cancellation::default(), || {
            Ok(options.model_dir.clone())
        })?;
        elapsed_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        if !turns.is_empty() && turns != next {
            return Err("Repeated native speaker inference returned different turns.".into());
        }
        turns = next;
    }
    owner.stop();
    println!(
        "{}",
        serde_json::json!({
            "adapter": "vox-jot-polyvoice-native", "adapter_version": ADAPTER_VERSION,
            "engine_version": "0.5.2", "model_id": POLYVOICE_DIARIZATION_ID,
            "device": "cpu", "evidence_tier": "diagnostic", "ranking_eligible": false,
        "models": crate::polyvoice_models::ASSETS.iter().map(|asset| serde_json::json!({
            "name": asset.name, "bytes": asset.bytes, "sha256": asset.sha256,
        })).collect::<Vec<_>>(),
            "elapsed_ms": elapsed_ms, "speaker_turns": turns,
        })
    );
    Ok(())
}
