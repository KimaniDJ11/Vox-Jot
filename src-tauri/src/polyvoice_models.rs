//! Bundled model identity shared by packaging and the native speaker owner.
pub struct Asset {
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}
pub const EMBEDDING: Asset = Asset {
    name: "wespeaker_resnet34.onnx",
    bytes: 26_534_127,
    sha256: "9fea6516d7ad6bf0a76c7689f5a49b65d330fad6dde96c91bb4435ffbfe056a1",
};
pub const VAD: Asset = Asset {
    name: "silero_vad.onnx",
    bytes: 2_327_524,
    sha256: "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3",
};
pub const ASSETS: &[&Asset] = &[&EMBEDDING, &VAD];
