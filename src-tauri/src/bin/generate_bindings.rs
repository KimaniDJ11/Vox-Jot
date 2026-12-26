use std::path::Path;

fn main() {
    let managed_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources/python/vox_jot_speech/models.generated.json");
    std::fs::write(
        &managed_path,
        vox_jot_app_lib::generate_managed_speech_contract()
            .expect("Generate managed Speech contract"),
    )
    .expect("Write bundled managed Speech contract");
    let contract_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-data/contracts/tts-controls.json");
    let contract =
        vox_jot_app_lib::generate_tts_control_contract().expect("Generate TTS control contract");
    std::fs::create_dir_all(contract_path.parent().unwrap())
        .expect("Create contract fixture directory");
    std::fs::write(&contract_path, contract).expect("Write generated TTS control contract");
    let installation_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/ttsInstallations.generated.json");
    std::fs::write(
        &installation_path,
        vox_jot_app_lib::generate_tts_installation_contract()
            .expect("Generate TTS installation contract"),
    )
    .expect("Write TTS installation contract");
    // Native code owns the schema; the repository formatter owns JSON layout.
    // Regeneration must not introduce formatting drift or require manual edits.
    let formatter =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../node_modules/prettier/bin/prettier.cjs");
    let formatted = std::process::Command::new("bun")
        .arg(formatter)
        .arg("--write")
        .args([&managed_path, &contract_path, &installation_path])
        .status()
        .expect("Run the installed repository formatter (bun install is required)");
    if !formatted.success() {
        eprintln!("Generated JSON formatting failed.");
        std::process::exit(1);
    }
    let bindings_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/bindings.ts");
    match vox_jot_app_lib::export_typescript_bindings(&bindings_path) {
        Ok(_) => println!(
            "Successfully generated/verified {}",
            bindings_path.display()
        ),
        Err(err) => {
            eprintln!("Error generating bindings: {err}");
            std::process::exit(1);
        }
    }
}
