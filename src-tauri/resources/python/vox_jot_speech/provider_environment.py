"""One executable provider recipe feeds installation, validation and identity."""
from dataclasses import dataclass, asdict
from importlib.metadata import version
import platform
from pathlib import Path
import sys
import subprocess

from .binding import ModelBinding
from .config import MANIFEST, EngineSpec


@dataclass(frozen=True)
class ProviderEnvironment:
    binding: ModelBinding
    packages: tuple[tuple[str, ...], ...]
    probe: str
    unidic: bool = False

    @property
    def provider_id(self):
        return self.binding.provider_id

    @property
    def model_id(self):
        return self.binding.model_id

    @property
    def bootstrap(self):
        # The sealed core guarantees pip/setuptools, not an installed wheel
        # distribution. Bootstrap wheel into the new environment as before.
        return tuple(f"{name}=={version(name)}" for name in ("pip", "setuptools")) + ("wheel",)

    @property
    def descriptor(self):
        return {"schema_version": 1, "model_binding": {k: str(v) for k, v in asdict(self.binding).items()},
                "core_version": MANIFEST["core_version"], "python": sys.version,
                "interpreter": str(Path(sys._base_executable).resolve()),
                "platform": [platform.system(), platform.machine()], "bootstrap": list(self.bootstrap),
                "packages": [list(group) for group in self.packages], "probe": self.probe, "unidic": self.unidic}

    def install(self, python: Path, operation, env):
        for packages in self.packages:
            operation.run([str(python), "-m", "pip", "install", *packages], env=env)
        if self.unidic:
            # Install only inside this fresh generation, never mutate an active
            # environment's dictionary or another worker's package authority.
            try:
                operation.run([str(python), "-c", """from pathlib import Path
import shutil, unidic, unidic_lite
target, lite = Path(unidic.DICDIR), Path(unidic_lite.DICDIR)
if not (target / 'mecabrc').exists():
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.is_symlink(): target.unlink()
    elif target.exists(): shutil.rmtree(target)
    try: target.symlink_to(lite, target_is_directory=True)
    except OSError: shutil.copytree(lite, target)
assert (target / 'mecabrc').is_file()
"""], env=env)
            except subprocess.CalledProcessError:
                operation.run([str(python), "-m", "unidic", "download"], env=env)
        expected = str(python.parent.parent)
        # Actual imports and the recipe's exact pins/provenance run once before
        # activation. A cached generation uses the real worker's normal load;
        # it does not repeat import subprocesses before every cold worker.
        operation.run([str(python), "-c", f"import sys; from pathlib import Path; assert Path(sys.prefix).resolve() == Path({expected!r}).resolve()\n" + self.probe], env=env)


def _probe(modules, requirements=()):
    pinned = dict(item.split("==", 1) for item in requirements if "==" in item)
    return f"""import importlib, importlib.metadata as metadata
assert all(metadata.version(name) == expected for name, expected in {pinned!r}.items())
for module in {tuple(modules)!r}: importlib.import_module(module)
"""


def plan(spec: EngineSpec, binding: ModelBinding, package_source: Path) -> ProviderEnvironment:
    provider = spec.provider_id
    if (provider, spec.model_id) != (binding.provider_id, binding.model_id):
        raise ValueError("The environment recipe belongs to another model binding.")
    if provider == "vibevoice":
        from .vibevoice import import_probe, resource_profile
        profile = resource_profile()
        target = {("Darwin", "arm64"): "macos-aarch64", ("Linux", "x86_64"): "linux-x64", ("Windows", "AMD64"): "windows-x64"}.get((platform.system(), platform.machine()))
        if target not in profile["platforms"]:
            raise RuntimeError("The pinned VibeVoice runtime is unavailable for this platform.")
        source = profile["source"]
        return ProviderEnvironment(binding, (tuple(profile["requirements"]), ("--no-deps", f"vibevoice @ {source['url']}#sha256={source['sha256']}")), import_probe())
    if provider == "openvoice":
        requirements = ("numpy==1.26.4", "torch", "torchaudio", "soundfile", "librosa==0.10.2.post1", "wavmark==0.0.3", "eng_to_ipa==0.0.2", "inflect==7.0.0", "unidecode==1.3.7", "pypinyin==0.50.0", "cn2an==0.5.22", "jieba==0.42.1")
        return ProviderEnvironment(binding, (requirements, ("--no-deps", str(package_source)), ("git+https://github.com/myshell-ai/MeloTTS.git",)), _probe(("openvoice.api", "melo.api"), requirements), unidic=True)
    if provider == "chatterbox":
        module = {"chatterbox-multilingual": "chatterbox.mtl_tts", "chatterbox-turbo": "chatterbox.tts_turbo", "chatterbox": "chatterbox.tts"}[spec.model_id]
        return ProviderEnvironment(binding, ((str(package_source),),), _probe((module, "chatterbox.vc")))
    if provider == "xtts":
        requirements = ("TTS==0.22.0", "transformers==4.46.3", "torchcodec")
        return ProviderEnvironment(binding, ((requirements[0],), requirements[1:]), _probe(("TTS.tts.models.xtts", "TTS.utils.synthesizer"), requirements))
    if provider == "supertonic":
        requirements = ("supertonic==1.2.1",)
        return ProviderEnvironment(binding, (requirements,), _probe(("supertonic",), requirements))
    if provider == "kokoro":
        source = "https://github.com/explosion/spacy-models/releases/download/en_core_web_sm-3.8.0/en_core_web_sm-3.8.0-py3-none-any.whl"
        return ProviderEnvironment(binding, ((str(package_source),), ("--no-deps", source)), _probe(("kokoro.model", "kokoro.pipeline", "en_core_web_sm")))
    raise ValueError("Unknown canonical Speech provider environment.")
