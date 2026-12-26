//! Immutable publisher artifacts. No latest URL or downloaded script is executable authority.
pub(super) const VERSION: &str = "0.40.8";
#[derive(Clone, Debug)]
pub(super) struct Bundle {
    pub platform: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub bytes: u64,
    pub executable: &'static str,
}
pub(super) fn bundle(os: &str, arch: &str) -> Option<Bundle> {
    match (os, arch) {
        ("macos", "aarch64" | "x86_64") => Some(Bundle {
            platform: "macos-universal",
            url: "https://github.com/ollama/ollama/releases/download/v0.40.8/ollama-darwin.tgz",
            sha256: "29fce20c736f62aa8885b1e83552c5fd8dcc63edc5ffc1b47f2de591a06cde44",
            bytes: 174796615,
            executable: "ollama",
        }),
        ("linux", "x86_64") => Some(Bundle {
            platform: "linux-x64",
            url: "https://github.com/ollama/ollama/releases/download/v0.40.8/ollama-linux-amd64.tar.zst",
            sha256: "0bb17cc19e9c1339ddbe0cba55148bf068f8f19dec8ec5fd531461aaa207282a",
            bytes: 1505219659,
            executable: "bin/ollama",
        }),
        ("linux", "aarch64") => Some(Bundle {
            platform: "linux-arm64",
            url: "https://github.com/ollama/ollama/releases/download/v0.40.8/ollama-linux-arm64.tar.zst",
            sha256: "f2e512f67f86ac5c53847e4e586ca8a9d3f359faf7a71cd69e37f12dcc63ded0",
            bytes: 1561304422,
            executable: "bin/ollama",
        }),
        ("windows", "x86_64") => Some(Bundle {
            platform: "windows-x64",
            url: "https://github.com/ollama/ollama/releases/download/v0.40.8/ollama-windows-amd64.zip",
            sha256: "04d1d43ac62c2deb0393307bb49fed7caf6b192de41bdd497aaa9488089d5552",
            bytes: 1582537058,
            executable: "ollama.exe",
        }),
        ("windows", "aarch64") => Some(Bundle {
            platform: "windows-arm64",
            url: "https://github.com/ollama/ollama/releases/download/v0.40.8/ollama-windows-arm64.zip",
            sha256: "b3e5c85dd5cd6708df8f49d04706e979ba5164ad39567c1794a45afb2252d2a2",
            bytes: 210719486,
            executable: "ollama.exe",
        }),
        _ => None,
    }
}
