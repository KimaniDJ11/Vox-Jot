use crate::voice_sample::VoiceSampleRecorder;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{AppHandle, Manager};
#[tauri::command]
#[specta::specta]
pub(crate) async fn voice_sample_start(
    app: AppHandle,
    window: tauri::WebviewWindow,
    recording_id: String,
) -> Result<(), String> {
    app.state::<Arc<VoiceSampleRecorder>>()
        .start(window.label().to_string(), recording_id)
        .await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn voice_sample_stop(
    app: AppHandle,
    window: tauri::WebviewWindow,
    recording_id: String,
) -> Result<Vec<u8>, String> {
    app.state::<Arc<VoiceSampleRecorder>>()
        .stop(window.label(), &recording_id)
        .await
}
#[tauri::command]
#[specta::specta]
pub(crate) fn voice_sample_cancel(
    app: AppHandle,
    window: tauri::WebviewWindow,
    recording_id: String,
) {
    app.state::<Arc<VoiceSampleRecorder>>()
        .cancel(window.label(), &recording_id);
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn voice_sample_save(
    file_path: String,
    wav_bytes: Vec<u8>,
) -> Result<String, String> {
    crate::background::run_background("save-voice-sample", move || async move {
        save_wav(file_path, wav_bytes)
    })
    .await
}
fn save_wav(file_path: String, wav_bytes: Vec<u8>) -> Result<String, String> {
    if wav_bytes.is_empty() {
        return Err("No microphone audio was captured.".into());
    }
    let mut reader = hound::WavReader::new(std::io::Cursor::new(&wav_bytes))
        .map_err(|_| "The microphone recording is not a valid WAV file.")?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.sample_rate != 16000
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || reader.duration() == 0
    {
        return Err("The microphone recording must contain mono 16 kHz PCM audio.".into());
    }
    for sample in reader.samples::<i16>() {
        sample.map_err(|_| "The microphone recording contains invalid audio data.")?;
    }
    let path = PathBuf::from(file_path.trim());
    if path.as_os_str().is_empty() {
        return Err("Choose a path for the recording.".into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Could not create the recording folder: {e}"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("Could not stage the recording: {e}"))?;
    std::io::Write::write_all(&mut file, &wav_bytes)
        .map_err(|e| format!("Could not write the recording: {e}"))?;
    file.persist(&path)
        .map_err(|e| format!("Could not save the recording: {}", e.error))?;
    Ok(path.to_string_lossy().into_owned())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_invalid_audio_does_not_replace_an_existing_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample.wav");
        std::fs::write(&path, b"prior recording").unwrap();
        assert!(save_wav(path.to_string_lossy().into_owned(), b"not WAV".to_vec()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"prior recording");
    }

    fn wav() -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut cursor,
            hound::WavSpec {
                channels: 1,
                sample_rate: 16000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for n in 0..1600 {
            writer
                .write_sample(((n as f32 * 0.2).sin() * 8000.0) as i16)
                .unwrap();
        }
        writer.finalize().unwrap();
        cursor.into_inner()
    }
    #[test]
    fn atomic_save_replaces_only_valid_audio_and_removes_failed_staging_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("nested/sample.wav");
        let bytes = wav();
        save_wav(path.to_string_lossy().into_owned(), bytes.clone()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(save_wav(path.to_string_lossy().into_owned(), wav()[..45].to_vec()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let directory = root.path().join("nested/directory.wav");
        std::fs::create_dir(&directory).unwrap();
        assert!(save_wav(directory.to_string_lossy().into_owned(), wav()).is_err());
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            2
        );
        assert!(save_wav(String::new(), wav()).is_err());
    }
}
