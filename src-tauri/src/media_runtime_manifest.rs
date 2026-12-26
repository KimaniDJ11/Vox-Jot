//! One build/runtime contract for the immutable, app-bundled media decoder.
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub ffmpeg_version: String,
    pub sources: BTreeMap<String, String>,
    pub recipe_sha256: String,
    pub platforms: BTreeMap<String, Artifact>,
}
#[derive(Deserialize)]
pub struct Artifact {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
    pub configure: Vec<String>,
}
fn is_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
pub fn platform_for(os: &str, arch: &str) -> Result<String, String> {
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        _ => return Err(format!("Unsupported media architecture: {arch}")),
    };
    match os {
        "macos" | "linux" | "windows" => Ok(format!("{os}-{arch}")),
        _ => Err(format!("Unsupported media platform: {os}")),
    }
}
impl Manifest {
    pub fn parse(json: &str) -> Result<Self, String> {
        let manifest: Self = serde_json::from_str(json)
            .map_err(|error| format!("Invalid media runtime manifest: {error}"))?;
        if manifest.schema_version != 1
            || manifest.ffmpeg_version.is_empty()
            || !manifest
                .ffmpeg_version
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
            || !is_digest(&manifest.recipe_sha256)
            || !manifest
                .sources
                .contains_key(&format!("ffmpeg-{}.tar.xz", manifest.ffmpeg_version))
            || manifest.sources.iter().any(|(name, digest)| {
                !is_digest(digest)
                    || name.is_empty()
                    || name == "."
                    || name == ".."
                    || !name.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
                    })
            })
            || manifest.platforms.is_empty()
        {
            return Err("Unsupported media runtime manifest.".into());
        }
        for platform in manifest.platforms.keys() {
            manifest.artifact(platform)?;
        }
        Ok(manifest)
    }
    pub fn artifact(&self, platform: &str) -> Result<&Artifact, String> {
        let expected = match platform {
            "macos-x64" | "macos-aarch64" | "linux-x64" | "linux-aarch64" => "ffmpeg",
            "windows-x64" | "windows-aarch64" => "ffmpeg.exe",
            _ => return Err(format!("Unsupported media platform: {platform}")),
        };
        let artifact = self
            .platforms
            .get(platform)
            .ok_or_else(|| format!("The bundled media decoder is unavailable for {platform}."))?;
        if artifact.path != format!("{platform}/{expected}")
            || !is_digest(&artifact.sha256)
            || artifact.bytes == 0
            || [
                "--disable-gpl",
                "--disable-nonfree",
                "--disable-network",
                "--disable-autodetect",
                "--enable-libmp3lame",
                "--enable-zlib",
            ]
            .iter()
            .any(|flag| !artifact.configure.iter().any(|actual| actual == flag))
            || artifact.configure.iter().any(|flag| {
                flag == "--enable-gpl"
                    || flag == "--enable-nonfree"
                    || (flag.starts_with("--enable-lib") && flag != "--enable-libmp3lame")
            })
        {
            return Err(format!(
                "Invalid bundled media decoder descriptor: {platform}"
            ));
        }
        Ok(artifact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn manifest() -> serde_json::Value {
        serde_json::json!({"schema_version":1,"ffmpeg_version":"9.0.2", "sources":{"ffmpeg-9.0.2.tar.xz":"a".repeat(64)}, "recipe_sha256":"c".repeat(64),
            "platforms":{"macos-aarch64":{"path":"macos-aarch64/ffmpeg", "sha256":"b".repeat(64),"bytes":123,
            "configure":["--disable-gpl","--disable-nonfree","--disable-network","--disable-autodetect","--enable-libmp3lame","--enable-zlib"]}}})
    }
    #[test]
    fn manifest_validates_paths_digests_license_and_actual_platform_availability() {
        let base = manifest();
        let parsed = Manifest::parse(&base.to_string()).unwrap();
        assert!(parsed.artifact("macos-aarch64").is_ok());
        assert!(parsed.artifact("windows-x64").is_err());
        for (field, invalid) in [("path", "../../ffmpeg"), ("sha256", "unverified")] {
            let mut value = base.clone();
            value["platforms"]["macos-aarch64"][field] = invalid.into();
            assert!(Manifest::parse(&value.to_string()).is_err());
        }
        let mut value = base;
        value["platforms"]["macos-aarch64"]["configure"][0] = "--enable-gpl".into();
        assert!(Manifest::parse(&value.to_string()).is_err());
        assert_eq!(platform_for("macos", "aarch64").unwrap(), "macos-aarch64");
        assert!(platform_for("macos", "unknown").is_err());
    }
}
