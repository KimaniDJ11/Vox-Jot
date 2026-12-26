#[path = "src/media_runtime_manifest.rs"]
mod media_runtime_manifest;
#[path = "src/polyvoice_models.rs"]
mod polyvoice_models;

fn verify_native_speaker_models() {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    for asset in polyvoice_models::ASSETS {
        let path = std::path::Path::new("resources/models/polyvoice").join(asset.name);
        println!("cargo:rerun-if-changed={}", path.display());
        let Ok(mut file) = std::fs::File::open(&path) else {
            if std::env::var("PROFILE").as_deref() == Ok("release") {
                panic!(
                    "The bundled Polyvoice model {} is required for release packaging",
                    asset.name
                );
            }
            println!(
                "cargo:warning=Missing {}; native speaker acceptance/release packaging is blocked",
                asset.name
            );
            continue;
        };
        assert_eq!(
            file.metadata().unwrap().len(),
            asset.bytes,
            "Bundled Polyvoice size mismatch: {}",
            asset.name
        );
        let mut hash = Sha256::new();
        let mut buffer = [0; 65_536];
        loop {
            let count = file
                .read(&mut buffer)
                .expect("Readable bundled speaker model");
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        assert_eq!(
            hash.finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            asset.sha256,
            "Bundled Polyvoice digest mismatch: {}",
            asset.name
        );
    }
}

fn verify_media_bundle() {
    use sha2::{Digest, Sha256};
    use std::path::Path;
    let root = Path::new("resources/media-runtime");
    println!("cargo:rerun-if-changed={}", root.display());
    assert!(
        !root.with_file_name("media-runtime.build-lock").exists(),
        "Media runtime build is still active"
    );
    assert!(
        !root.with_file_name("media-runtime.previous").exists(),
        "Media runtime activation needs recovery"
    );
    let manifest = media_runtime_manifest::Manifest::parse(
        &std::fs::read_to_string(root.join("manifest.json"))
            .expect("Build the media runtime before compiling"),
    )
    .expect("Valid bundled decoder manifest");
    let platform = media_runtime_manifest::platform_for(
        &std::env::var("CARGO_CFG_TARGET_OS").unwrap(),
        &std::env::var("CARGO_CFG_TARGET_ARCH").unwrap(),
    )
    .expect("Supported media target");
    // Source CI may compile unbuilt platforms; packaging cannot publish them.
    let artifact = match manifest.artifact(&platform) {
        Ok(artifact) => artifact,
        Err(error) if std::env::var("PROFILE").as_deref() != Ok("release") => {
            println!("cargo:warning={error}; release packaging is blocked");
            return;
        }
        Err(error) => panic!("{error}; build the target media runtime first"),
    };
    let path = root.join(&artifact.path);
    assert!(!std::fs::symlink_metadata(&path)
        .expect("Bundled decoder is required")
        .file_type()
        .is_symlink());
    let bytes = std::fs::read(path).expect("Bundled decoder is readable");
    let actual: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        bytes.len() as u64,
        artifact.bytes,
        "Bundled decoder size mismatch"
    );
    assert_eq!(actual, artifact.sha256, "Bundled decoder digest mismatch");
    for (name, expected) in &manifest.sources {
        let source = std::fs::read(root.join("source").join(name))
            .expect("Exact corresponding media sources are required");
        let actual: String = Sha256::digest(source)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(&actual, expected, "Media source digest mismatch: {name}");
    }
    let recipe = std::fs::read(root.join("build-recipe.py"))
        .expect("Corresponding build recipe is required");
    let actual: String = Sha256::digest(recipe)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        actual, manifest.recipe_sha256,
        "Media recipe digest mismatch"
    );
}

fn main() {
    verify_media_bundle();
    verify_native_speaker_models();
    println!("cargo:rerun-if-env-changed=SENTRY_DSN");
    println!("cargo:rerun-if-env-changed=VOX_JOT_DISTRIBUTION");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rustc-check-cfg=cfg(vox_jot_app_store)");

    if std::env::var("VOX_JOT_DISTRIBUTION")
        .map(|value| value == "app-store")
        .unwrap_or(false)
    {
        println!("cargo:rustc-cfg=vox_jot_app_store");
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    build_apple_intelligence_bridge();

    generate_tray_translations();

    tauri_build::build()
}

/// Generate tray menu translations from frontend locale files.
///
/// Source of truth: src/i18n/locales/*/translation.json
/// The English "tray" section defines the struct fields.
fn generate_tray_translations() {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    let out_dir = std::env::var("OUT_DIR").unwrap();
    let locales_dir = Path::new("../src/i18n/locales");

    println!("cargo:rerun-if-changed=../src/i18n/locales");

    // Collect all locale translations
    let mut translations: BTreeMap<String, serde_json::Value> = BTreeMap::new();

    for entry in fs::read_dir(locales_dir).unwrap().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let lang = path.file_name().unwrap().to_str().unwrap().to_string();
        let json_path = path.join("translation.json");

        println!("cargo:rerun-if-changed={}", json_path.display());

        let content = fs::read_to_string(&json_path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();

        if let Some(tray) = parsed.get("tray").cloned() {
            translations.insert(lang, tray);
        }
    }

    // English defines the schema
    let english = translations.get("en").unwrap().as_object().unwrap();
    let fields: Vec<_> = english
        .keys()
        .map(|k| (camel_to_snake(k), k.clone()))
        .collect();

    // Generate code
    let mut out = String::from(
        "// Auto-generated from src/i18n/locales/*/translation.json - do not edit\n\n",
    );

    // Struct
    out.push_str("#[derive(Debug, Clone)]\npub struct TrayStrings {\n");
    for (rust_field, _) in &fields {
        out.push_str(&format!("    pub {rust_field}: String,\n"));
    }
    out.push_str("}\n\n");

    // Static map
    out.push_str(
        "pub static TRANSLATIONS: Lazy<HashMap<&'static str, TrayStrings>> = Lazy::new(|| {\n",
    );
    out.push_str("    let mut m = HashMap::new();\n");

    for (lang, tray) in &translations {
        out.push_str(&format!("    m.insert(\"{lang}\", TrayStrings {{\n"));
        for (rust_field, json_key) in &fields {
            let val = tray.get(json_key).and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!(
                "        {rust_field}: \"{}\".to_string(),\n",
                escape_string(val)
            ));
        }
        out.push_str("    });\n");
    }

    out.push_str("    m\n});\n");

    fs::write(Path::new(&out_dir).join("tray_translations.rs"), out).unwrap();

    let _ = (translations.len(), fields.len());
}

fn camel_to_snake(s: &str) -> String {
    s.chars()
        .enumerate()
        .fold(String::new(), |mut acc, (i, c)| {
            if c.is_uppercase() && i > 0 {
                acc.push('_');
            }
            acc.push(c.to_lowercase().next().unwrap());
            acc
        })
}

fn escape_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn build_apple_intelligence_bridge() {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const REAL_SWIFT_FILE: &str = "swift/apple_intelligence.swift";
    const UNAVAILABLE_SWIFT_FILE: &str = "swift/apple_intelligence_unavailable.swift";
    const APPLE_SPEECH_SWIFT_FILE: &str = "swift/apple_speech.swift";
    const APPLE_SPEECH_UNAVAILABLE_SWIFT_FILE: &str = "swift/apple_speech_unavailable.swift";
    const ACTIVE_BROWSER_URL_SWIFT_FILE: &str = "swift/active_browser_url.swift";
    const ACTIVE_BROWSER_URL_UNAVAILABLE_SWIFT_FILE: &str =
        "swift/active_browser_url_unavailable.swift";
    const SCREEN_CONTEXT_CAPTURE_GATE_SWIFT_FILE: &str = "swift/screen_context_capture_gate.swift";
    const SCREEN_CONTEXT_SWIFT_FILE: &str = "swift/screen_context.swift";
    const SECURITY_SCOPED_BOOKMARKS_SWIFT_FILE: &str = "swift/security_scoped_bookmarks.swift";
    const MEETING_CAPTURE_SWIFT_FILE: &str = "swift/meeting_capture.swift";
    const BRIDGE_HEADER: &str = "swift/apple_intelligence_bridge.h";

    println!("cargo:rerun-if-changed={REAL_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={UNAVAILABLE_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={APPLE_SPEECH_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={APPLE_SPEECH_UNAVAILABLE_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={ACTIVE_BROWSER_URL_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={ACTIVE_BROWSER_URL_UNAVAILABLE_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={SCREEN_CONTEXT_CAPTURE_GATE_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={SCREEN_CONTEXT_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={SECURITY_SCOPED_BOOKMARKS_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={MEETING_CAPTURE_SWIFT_FILE}");
    println!("cargo:rerun-if-changed={BRIDGE_HEADER}");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    // Keep Swift/Clang module caches inside Cargo OUT_DIR so builds work in
    // sandboxed environments that cannot write to user cache directories.
    let swift_module_cache_dir = out_dir.join("swift-module-cache");
    let clang_module_cache_dir = out_dir.join("clang-module-cache");
    fs::create_dir_all(&swift_module_cache_dir)
        .expect("Failed to create Swift module cache directory");
    fs::create_dir_all(&clang_module_cache_dir)
        .expect("Failed to create Clang module cache directory");
    let swift_module_cache_dir_str = swift_module_cache_dir
        .to_str()
        .expect("Failed to convert Swift module cache dir to string");
    let clang_module_cache_arg = format!(
        "-fmodules-cache-path={}",
        clang_module_cache_dir
            .to_str()
            .expect("Failed to convert Clang module cache dir to string")
    );
    let object_paths = [
        out_dir.join("apple_intelligence.o"),
        out_dir.join("screen_context.o"),
        out_dir.join("apple_speech.o"),
        out_dir.join("active_browser_url.o"),
        out_dir.join("security_scoped_bookmarks.o"),
        out_dir.join("meeting_capture.o"),
    ];
    let static_lib_path = out_dir.join("libapple_intelligence.a");

    let sdk_path = String::from_utf8(
        Command::new("xcrun")
            .args(["--sdk", "macosx", "--show-sdk-path"])
            .output()
            .expect("Failed to locate macOS SDK")
            .stdout,
    )
    .expect("SDK path is not valid UTF-8")
    .trim()
    .to_string();
    let clang_resource_dir = String::from_utf8(
        Command::new("xcrun")
            .args(["clang", "-print-resource-dir"])
            .output()
            .expect("Failed to locate the active Clang resource directory")
            .stdout,
    )
    .expect("Clang resource path is not valid UTF-8")
    .trim()
    .to_string();
    let clang_runtime_lib = Path::new(&clang_resource_dir).join("lib/darwin");
    if !clang_runtime_lib.is_dir() {
        panic!(
            "Active Clang runtime directory is missing: {}",
            clang_runtime_lib.display()
        );
    }

    // Check if the SDK supports FoundationModels (required for Apple Intelligence)
    let framework_path =
        Path::new(&sdk_path).join("System/Library/Frameworks/FoundationModels.framework");
    let has_foundation_models = framework_path.exists();
    let has_speech_analyzer = sdk_supports_speech_analyzer(Path::new(&sdk_path));

    let profile = std::env::var("PROFILE").unwrap_or_default();
    let allow_dev_swift_fallbacks = profile != "release"
        && std::env::var("VOX_JOT_ALLOW_SWIFT_DEV_FALLBACKS").as_deref() == Ok("1");

    let source_file = if has_foundation_models {
        REAL_SWIFT_FILE
    } else if allow_dev_swift_fallbacks {
        UNAVAILABLE_SWIFT_FILE
    } else {
        panic!(
            "FoundationModels.framework is missing from the macOS SDK. Install an SDK with FoundationModels support or set VOX_JOT_ALLOW_SWIFT_DEV_FALLBACKS=1 for local debug-only builds."
        );
    };
    let speech_source_file = if has_speech_analyzer {
        APPLE_SPEECH_SWIFT_FILE
    } else if allow_dev_swift_fallbacks {
        APPLE_SPEECH_UNAVAILABLE_SWIFT_FILE
    } else {
        panic!(
            "SpeechAnalyzer is missing from the macOS SDK. Install an SDK with SpeechAnalyzer support or set VOX_JOT_ALLOW_SWIFT_DEV_FALLBACKS=1 for local debug-only builds."
        );
    };
    let browser_url_source_file = ACTIVE_BROWSER_URL_SWIFT_FILE;

    for source in [
        source_file,
        SCREEN_CONTEXT_CAPTURE_GATE_SWIFT_FILE,
        SCREEN_CONTEXT_SWIFT_FILE,
        speech_source_file,
        browser_url_source_file,
        SECURITY_SCOPED_BOOKMARKS_SWIFT_FILE,
        MEETING_CAPTURE_SWIFT_FILE,
    ] {
        if !Path::new(source).exists() {
            panic!("Source file {} is missing!", source);
        }
    }

    let swiftc_path = String::from_utf8(
        Command::new("xcrun")
            .args(["--find", "swiftc"])
            .output()
            .expect("Failed to locate swiftc")
            .stdout,
    )
    .expect("swiftc path is not valid UTF-8")
    .trim()
    .to_string();

    let toolchain_swift_lib = Path::new(&swiftc_path)
        .parent()
        .and_then(|p| p.parent())
        .map(|root| root.join("lib/swift/macosx"))
        .expect("Unable to determine Swift toolchain lib directory");
    let sdk_swift_lib = Path::new(&sdk_path).join("usr/lib/swift");

    // Use macOS 11.0 as deployment target for compatibility
    // The @available(macOS 26.0, *) checks in Swift handle runtime availability
    // Weak linking for FoundationModels is handled via cargo:rustc-link-arg below
    let compile_swift_sources = |sources: &[&str], object_path: &Path| {
        let mut args = vec![
            "swiftc".to_string(),
            "-target".to_string(),
            "arm64-apple-macosx11.0".to_string(),
            "-sdk".to_string(),
            sdk_path.clone(),
            "-O".to_string(),
            "-module-cache-path".to_string(),
            swift_module_cache_dir_str.to_string(),
            "-sdk-module-cache-path".to_string(),
            swift_module_cache_dir_str.to_string(),
            "-Xcc".to_string(),
            clang_module_cache_arg.clone(),
            "-import-objc-header".to_string(),
            BRIDGE_HEADER.to_string(),
        ];
        if sources.len() == 1 {
            args.push("-c".to_string());
        } else {
            // Multiple Swift inputs need WMO to emit a single object file.
            args.push("-whole-module-optimization".to_string());
            args.push("-emit-object".to_string());
            args.push("-module-name".to_string());
            args.push("VoxJotScreenContext".to_string());
        }
        args.extend(sources.iter().map(|source| (*source).to_string()));
        args.push("-o".to_string());
        args.push(
            object_path
                .to_str()
                .expect("Failed to convert object path to string")
                .to_string(),
        );
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        Command::new("xcrun")
            .args(argv)
            .output()
            .expect("Failed to invoke swiftc for Apple Intelligence bridge")
    };
    let compile_swift_source =
        |source: &str, object_path: &Path| compile_swift_sources(&[source], object_path);

    // Apple Intelligence source can use Swift macros. Production builds must
    // compile the real implementation; local debug builds may opt into the
    // unavailable-response implementation when the Swift toolchain cannot run
    // swift-plugin-server.
    let mut apple_intelligence_source_file = source_file;
    let ai_output = compile_swift_source(apple_intelligence_source_file, &object_paths[0]);
    if !ai_output.status.success() {
        let stderr = String::from_utf8_lossy(&ai_output.stderr);
        if apple_intelligence_source_file == REAL_SWIFT_FILE && allow_dev_swift_fallbacks {
            println!(
                "cargo:warning=Apple Intelligence Swift macros unavailable; using debug-only unavailable-response implementation"
            );
            apple_intelligence_source_file = UNAVAILABLE_SWIFT_FILE;
            let unavailable_output =
                compile_swift_source(apple_intelligence_source_file, &object_paths[0]);
            if !unavailable_output.status.success() {
                eprintln!("{}", String::from_utf8_lossy(&unavailable_output.stderr));
                panic!("swiftc failed to compile {apple_intelligence_source_file}");
            }
        } else {
            eprintln!("{stderr}");
            panic!("swiftc failed to compile {apple_intelligence_source_file}");
        }
    }

    // Gate + screen_context must share one swiftc unit so the gate type is in scope.
    {
        let output = compile_swift_sources(
            &[
                SCREEN_CONTEXT_CAPTURE_GATE_SWIFT_FILE,
                SCREEN_CONTEXT_SWIFT_FILE,
            ],
            &object_paths[1],
        );
        if !output.status.success() {
            eprintln!("{}", String::from_utf8_lossy(&output.stderr));
            panic!(
                "swiftc failed to compile {SCREEN_CONTEXT_CAPTURE_GATE_SWIFT_FILE}+{SCREEN_CONTEXT_SWIFT_FILE}"
            );
        }
    }

    for (source, object_path) in [
        (speech_source_file, &object_paths[2]),
        (browser_url_source_file, &object_paths[3]),
        (SECURITY_SCOPED_BOOKMARKS_SWIFT_FILE, &object_paths[4]),
        (MEETING_CAPTURE_SWIFT_FILE, &object_paths[5]),
    ] {
        let output = compile_swift_source(source, object_path);
        if !output.status.success() {
            eprintln!("{}", String::from_utf8_lossy(&output.stderr));
            panic!("swiftc failed to compile {source}");
        }
    }

    let status = Command::new("libtool")
        .arg("-static")
        .arg("-o")
        .arg(
            static_lib_path
                .to_str()
                .expect("Failed to convert static lib path to string"),
        )
        .args(object_paths.iter().map(|path| {
            path.to_str()
                .expect("Failed to convert object path to string")
        }))
        .status()
        .expect("Failed to create static library for Apple Intelligence bridge");

    if !status.success() {
        panic!("libtool failed for Apple Intelligence bridge");
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=apple_intelligence");
    println!(
        "cargo:rustc-link-search=native={}",
        toolchain_swift_lib.display()
    );
    println!("cargo:rustc-link-search=native={}", sdk_swift_lib.display());
    println!(
        "cargo:rustc-link-search=native={}",
        clang_runtime_lib.display()
    );
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=Vision");
    println!("cargo:rustc-link-arg=-weak_framework");
    println!("cargo:rustc-link-arg=ScreenCaptureKit");

    if has_foundation_models {
        // Use weak linking so the app can launch on systems without FoundationModels
        println!("cargo:rustc-link-arg=-weak_framework");
        println!("cargo:rustc-link-arg=FoundationModels");
    }
    if has_speech_analyzer {
        println!("cargo:rustc-link-arg=-weak_framework");
        println!("cargo:rustc-link-arg=Speech");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
    }

    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn sdk_supports_speech_analyzer(sdk_path: &std::path::Path) -> bool {
    let swiftmodule_dir =
        sdk_path.join("System/Library/Frameworks/Speech.framework/Modules/Speech.swiftmodule");
    let candidates = [
        swiftmodule_dir.join("arm64-apple-macos.swiftinterface"),
        swiftmodule_dir.join("arm64e-apple-macos.swiftinterface"),
        swiftmodule_dir.join("Project/arm64-apple-macos.swiftsourceinfo"),
    ];
    candidates.iter().any(|path| {
        std::fs::read_to_string(path)
            .map(|content| {
                content.contains("SpeechAnalyzer") && content.contains("SpeechTranscriber")
            })
            .unwrap_or(false)
    })
}
