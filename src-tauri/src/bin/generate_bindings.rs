use std::path::Path;

fn main() {
    let contract_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../test-data/contracts/tts-controls.json");
    let contract =
        vox_jot_app_lib::generate_tts_control_contract().expect("Generate TTS control contract");
    std::fs::create_dir_all(contract_path.parent().unwrap())
        .expect("Create contract fixture directory");
    std::fs::write(&contract_path, contract).expect("Write generated TTS control contract");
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
