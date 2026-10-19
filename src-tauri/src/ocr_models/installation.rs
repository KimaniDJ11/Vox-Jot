//! OCR mutation boundary: preparation leaves prior readers usable. Commit uses
//! the existing cache/transition locks briefly and rejects active model readers.
use super::{access, OcrBackendKind, OcrCatalogEntry, NEURAL_ROUTE_CACHE};
use crate::{artifact_install::ActivationGuard, settings::get_settings};
use std::path::Path;
use tauri::AppHandle;

pub(super) struct ModelMutation {
    app: AppHandle,
    id: String,
    ticket: Option<access::Mutation>,
    committed: bool,
}
impl ModelMutation {
    pub(super) fn begin(app: &AppHandle, id: &str) -> Result<Self, String> {
        let ticket = {
            let mut cache = NEURAL_ROUTE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            let ticket = cache.access.begin(id)?;
            cache.revision = cache.revision.wrapping_add(1);
            ticket
        };
        let guard = Self {
            app: app.clone(),
            id: id.into(),
            ticket: Some(ticket),
            committed: false,
        };
        crate::ocr_runtime::shared().release_idle_model_if(id, |warm| {
            guard.ticket.as_ref().unwrap().only_idle_worker(warm)
        })?;
        if guard.ticket.as_ref().unwrap().has_readers() {
            return Err("This OCR model is in use. Wait for the current capture or preview to finish, then retry; the prior installation was preserved.".into());
        }
        Ok(guard)
    }
}
impl ActivationGuard for ModelMutation {
    fn committed(&mut self) {
        let mut cache = NEURAL_ROUTE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.access.advance(&self.id);
        cache.revision = cache.revision.wrapping_add(1);
        if cache.selected_id.as_deref() == Some(self.id.as_str()) {
            cache.route = None;
        }
        self.committed = true;
    }
}
impl Drop for ModelMutation {
    fn drop(&mut self) {
        {
            let mut cache = NEURAL_ROUTE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .access
                .finish(self.ticket.take().unwrap(), self.committed);
            cache.revision = cache.revision.wrapping_add(1);
        }
        if self.committed {
            super::refresh_neural_route_cache(&self.app, &get_settings(&self.app));
        }
    }
}

pub(super) fn validate(root: &Path, entry: &OcrCatalogEntry) -> Result<(), String> {
    for name in entry.required_files {
        if !root
            .join(name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return Err(format!("The model folder is missing required file {name}; the prior installation was preserved."));
        }
    }
    if !super::compute_runnable(entry.backend, root) {
        return Err("The model folder does not contain the required OCR loader files; the prior installation was preserved.".into());
    }
    if matches!(entry.backend, OcrBackendKind::TessdataPack) {
        let pack =
            super::locate_tessdata_pack_dir(root).ok_or("The OCR language pack is missing.")?;
        for file in std::fs::read_dir(pack).map_err(|e| e.to_string())? {
            let path = file.map_err(|e| e.to_string())?.path();
            if path.extension().is_some_and(|e| e == "traineddata") {
                validate_traineddata(&path)?;
            }
        }
    } else if !matches!(entry.backend, OcrBackendKind::PaddleDetRec) {
        let mut count = 0;
        for file in std::fs::read_dir(root).map_err(|e| e.to_string())? {
            let path = file.map_err(|e| e.to_string())?.path();
            if path.extension().is_some_and(|e| e == "safetensors") {
                validate_safetensors(&path)?;
                count += 1;
            }
        }
        if count == 0 {
            return Err("The OCR model is missing safetensors weights.".into());
        }
    }
    if !matches!(
        entry.backend,
        OcrBackendKind::TessdataPack | OcrBackendKind::PaddleDetRec
    ) {
        let config: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.join("config.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|_| "The OCR model configuration is invalid JSON.")?;
        if !config.is_object() {
            return Err("The OCR model configuration must be an object.".into());
        }
        for index in [
            "model.safetensors.index.json",
            "pytorch_model.bin.index.json",
        ] {
            let path = root.join(index);
            if !path.exists() {
                continue;
            }
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
                    .map_err(|_| "The model weight index is invalid.")?;
            let weights = value
                .get("weight_map")
                .and_then(|m| m.as_object())
                .filter(|m| !m.is_empty())
                .ok_or("The model weight index has no shards.")?;
            for file in weights.values() {
                let file = file.as_str().ok_or("Invalid model shard name.")?;
                crate::artifact_download::hf::validate_relative(file)?;
                if !root
                    .join(file)
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() > 0)
                {
                    return Err(format!("The model is missing weight shard {file}."));
                }
            }
        }
    }
    Ok(())
}

fn validate_traineddata(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)
        .map_err(|_| "The OCR language pack header is truncated.")?;
    let count = i32::from_le_bytes(bytes);
    if !(1..=1024).contains(&count) || size < 4 + count as u64 * 8 {
        return Err("The OCR language pack header is invalid.".into());
    }
    Ok(())
}
fn validate_safetensors(path: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes)
        .map_err(|_| "The OCR weights header is truncated.")?;
    let length = u64::from_le_bytes(bytes);
    if !(2..=16 * 1024 * 1024).contains(&length) || size <= 8 + length {
        return Err("The OCR weights header is invalid or truncated.".into());
    }
    let mut header = vec![0; length as usize];
    file.read_exact(&mut header)
        .map_err(|_| "The OCR weights header is truncated.")?;
    let value: serde_json::Value =
        serde_json::from_slice(&header).map_err(|_| "The OCR weights header is invalid JSON.")?;
    let values = value
        .as_object()
        .ok_or("The OCR weights header must be an object.")?;
    let mut tensors = 0;
    for (name, value) in values {
        if name == "__metadata__" {
            continue;
        }
        let offsets = value
            .get("data_offsets")
            .and_then(|v| v.as_array())
            .filter(|v| v.len() == 2)
            .ok_or("The OCR tensor offsets are invalid.")?;
        let begin = offsets[0].as_u64().ok_or("Invalid tensor offset.")?;
        let end = offsets[1].as_u64().ok_or("Invalid tensor offset.")?;
        if begin > end
            || end > size - 8 - length
            || value.get("dtype").and_then(|v| v.as_str()).is_none()
            || value.get("shape").and_then(|v| v.as_array()).is_none()
        {
            return Err("The OCR tensor header does not match its payload.".into());
        }
        tensors += 1;
    }
    if tensors == 0 {
        return Err("The OCR model has no weight tensors.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};
    fn weights() -> Vec<u8> {
        let mut header = serde_json::to_vec(
            &serde_json::json!({"weight":{"dtype":"F32","shape":[1],"data_offsets":[0,4]}}),
        )
        .unwrap();
        while !header.len().is_multiple_of(8) {
            header.push(b' ');
        }
        let mut file = (header.len() as u64).to_le_bytes().to_vec();
        file.extend(header);
        file.extend(1f32.to_le_bytes());
        file
    }
    fn model(id: &str) -> &'static OcrCatalogEntry {
        super::super::CATALOG
            .iter()
            .find(|entry| entry.id == id)
            .unwrap()
    }
    #[test]
    fn canonical_vl_recipes_validate_config_binary_headers_and_every_declared_shard() {
        for entry in super::super::CATALOG.iter().filter(|e| {
            !matches!(
                e.backend,
                OcrBackendKind::TessdataPack | OcrBackendKind::PaddleDetRec
            )
        }) {
            let temp = tempfile::tempdir().unwrap();
            for file in entry.required_files {
                let path = temp.path().join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, b"{}").unwrap();
            }
            fs::write(temp.path().join("config.json"), b"{}").unwrap();
            fs::write(temp.path().join("model.safetensors"), weights()).unwrap();
            validate(temp.path(), entry).unwrap();
            fs::write(
                temp.path().join("model.safetensors.index.json"),
                br#"{"weight_map":{"weight":"missing.safetensors"}}"#,
            )
            .unwrap();
            assert!(validate(temp.path(), entry)
                .unwrap_err()
                .contains("missing"));
        }
    }
    #[test]
    fn malformed_or_truncated_vl_weights_and_unsafe_shard_names_are_not_installed() {
        let entry = model("qwen2.5-vl-3b");
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("config.json"), b"{}").unwrap();
        fs::write(temp.path().join("model.safetensors"), b"invalid").unwrap();
        assert!(validate(temp.path(), entry).is_err());
        fs::write(temp.path().join("model.safetensors"), weights()).unwrap();
        fs::write(temp.path().join("config.json"), b"[]").unwrap();
        assert!(validate(temp.path(), entry).is_err());
        fs::write(temp.path().join("config.json"), b"{}").unwrap();
        fs::write(
            temp.path().join("model.safetensors.index.json"),
            br#"{"weight_map":{"weight":"../escape.safetensors"}}"#,
        )
        .unwrap();
        assert!(validate(temp.path(), entry).is_err());
    }
    #[test]
    fn empty_or_placeholder_tessdata_is_not_a_successful_import() {
        let entry = model("tessdata-best");
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("eng.traineddata"), b"").unwrap();
        assert!(validate(temp.path(), entry).is_err());
        fs::write(temp.path().join("eng.traineddata"), b"fake").unwrap();
        assert!(validate(temp.path(), entry).is_err());
    }
    #[test]
    #[ignore = "opt-in local import and real Tesseract source diagnostic; not installed-app acceptance"]
    fn real_local_snapshot_import_runs_through_native_tesseract_backend() {
        assert_eq!(
            std::env::var("VOX_JOT_REAL_OCR_IMPORT_DIAGNOSTIC").as_deref(),
            Ok("1")
        );
        let source=std::env::var_os("VOX_JOT_OCR_DIAGNOSTIC_TRAINEDDATA").map(std::path::PathBuf::from).expect("Pass an existing public English traineddata file for this explicit source diagnostic.");
        let temp = tempfile::tempdir().unwrap();
        let selected = temp.path().join("selected");
        let target = temp.path().join("managed");
        fs::create_dir(&selected).unwrap();
        fs::copy(&source, selected.join("eng.traineddata")).unwrap();
        let started = std::time::Instant::now();
        let entry = model("tessdata-best");
        let receipt = crate::artifact_install::local::import_directory(
            crate::artifact_install::local::LocalInstall {
                domain: "ocr-diagnostic".into(),
                id: entry.id.into(),
                source: selected,
                target: target.clone(),
                replace_existing: false,
                cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                progress: None,
            },
            |root| validate(root, entry),
            || Ok(()),
        )
        .unwrap();
        let import_ms = started.elapsed().as_secs_f64() * 1000.;
        // Owned synthetic block glyphs, no private screen or user document.
        let glyphs: [[u8; 7]; 6] = [
            [17, 17, 17, 17, 17, 10, 4],
            [14, 17, 17, 17, 17, 17, 14],
            [17, 17, 10, 4, 10, 17, 17],
            [7, 2, 2, 2, 18, 18, 12],
            [14, 17, 17, 17, 17, 17, 14],
            [31, 4, 4, 4, 4, 4, 4],
        ];
        let scale = 12usize;
        let width = 6 * 7 * scale + 2 * scale;
        let height = 12 * scale;
        let mut pixels = vec![255u8; width * height * 4];
        for (g, glyph) in glyphs.iter().enumerate() {
            for (y, row) in glyph.iter().enumerate() {
                for x in 0..5 {
                    if row & (1 << (4 - x)) != 0 {
                        for py in 0..scale {
                            for px in 0..scale {
                                let offset =
                                    (((y + 2) * scale + py) * width + (g * 7 + x + 1) * scale + px)
                                        * 4;
                                pixels[offset..offset + 3].fill(0);
                            }
                        }
                    }
                }
            }
        }
        let frame = crate::screen_context_ocr_backup::OcrFrame::new_packed(
            width as u32,
            height as u32,
            &pixels,
            crate::screen_context_ocr_backup::PixelFormat::Bgra8,
        );
        let route = crate::ocr_backend::NeuralRoute {
            backend: entry.backend,
            catalog_id: entry.id.into(),
            install_dir: target,
            lease: crate::ocr_models::ReadLease::fixture(1),
        };
        let inference = std::time::Instant::now();
        let snippets = crate::ocr_backend::run(crate::ocr_backend::NeuralOcrRequest {
            route: &route,
            frame: &frame,
            quality: crate::settings::OcrQualityMode::Accurate,
            timeout: std::time::Duration::from_secs(5),
        })
        .unwrap();
        let inference_ms = inference.elapsed().as_secs_f64() * 1000.;
        let text = snippets
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!text.trim().is_empty());
        let evidence = serde_json::json!({"artifact_id":entry.id,"bytes":receipt.bytes,"files":receipt.files,"local_origin":receipt.local_import,"import_ms":import_ms,"inference_ms":inference_ms,"actual_text":text,"expected_text":"VOX JOT","helper_origin":"explicit pre-existing diagnostic binary, not app-managed delivery proof","installed_app":false,"rank_eligible":false});
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "OCR_LOCAL_IMPORT_DIAGNOSTIC {evidence}").unwrap();
    }
}
