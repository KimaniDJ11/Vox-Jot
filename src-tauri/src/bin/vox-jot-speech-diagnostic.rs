fn main() {
    if let Err(error) = vox_jot_app_lib::polyvoice_diagnostic_main() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
