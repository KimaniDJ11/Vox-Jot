#!/usr/bin/env python3
"""Refresh source evidence for the pinned MLX argument contract; no model loads.

Run after changing the pinned adapter dependency. This downloads primary Python
source into memory and updates only a generated test fixture, never an install.
"""
import ast
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
REQUIREMENTS = ROOT / "src-tauri/resources/python/vox_jot_mlx_tts/requirements.txt"
FILES = {
    "mlx_kokoro": "kokoro/kokoro.py",
    "mlx_chatterbox": "chatterbox/chatterbox.py",
    "mlx_qwen3tts": "qwen3_tts/qwen3_tts.py",
    "mlx_dia": "dia/dia.py",
    "mlx_spark": "spark/spark.py",
    "mlx_ming_omni": "bailingmm/bailingmm.py",
    "mlx_pocket_tts": "pocket_tts/pocket_tts.py",
    "mlx_voxtral_tts": "voxtral_tts/voxtral_tts.py",
    "mlx_fish_audio": "fish_qwen3_omni/fish_speech.py",
    "mlx_longcat_audiodit": "longcat_audiodit/longcat_audiodit.py",
    "mlx_soprano": "soprano/soprano.py",
    "mlx_higgs_audio": "higgs_audio/model.py",
    "mlx_moss_tts": "moss_tts_nano/moss_tts_nano.py",
    "mlx_irodori_tts": "irodori_tts/irodori_tts.py",
    "mlx_vibevoice": "vibevoice/vibevoice.py",
    "mlx_omnivoice": "omnivoice/omnivoice.py",
    "mlx_breeze_tts": "breeze_tts/breeze_tts.py",
    "mlx_zonos2": "zonos2/model.py",
    "mlx_orpheus": "owned:models/llama.py",
    "mlx_lfm_audio": "owned:generation.py",
    "mlx_voxcpm": "owned:generation.py",
}


def generate():
    revision = re.search(r"github.com/Blaizzy/mlx-audio/archive/([a-f0-9]{40})", REQUIREMENTS.read_text()).group(1)

    def inspect(item):
        provider, relative = item
        if relative.startswith("owned:"):
            path = ROOT / "src-tauri/resources/python/vox_jot_mlx_tts" / relative.removeprefix("owned:")
            data = path.read_bytes()
            source = str(path.relative_to(ROOT))
        else:
            source = f"https://raw.githubusercontent.com/Blaizzy/mlx-audio/{revision}/mlx_audio/tts/models/{relative}"
            with urllib.request.urlopen(source, timeout=30) as response:
                data = response.read()
        tree = ast.parse(data)
        signatures = []
        for node in ast.walk(tree):
            if isinstance(node, ast.ClassDef) and node.name == "Model":
                for method in node.body:
                    if isinstance(method, ast.FunctionDef) and method.name == "generate":
                        signatures.append([arg.arg for arg in method.args.args + method.args.kwonlyargs])
        if not signatures and provider not in {"mlx_lfm_audio", "mlx_voxcpm"}:
            raise ValueError(f"No explicit Model.generate contract in {source}")
        return provider, {"source": source, "sha256": hashlib.sha256(data).hexdigest(), "parameters": signatures[0] if signatures else []}

    with ThreadPoolExecutor(max_workers=6) as pool:
        providers = dict(pool.map(inspect, FILES.items()))
    return {"revision": revision, "providers": providers}


if __name__ == "__main__":
    target = ROOT / "test-data/contracts/mlx-tts-sources.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(generate(), indent=2, sort_keys=True) + "\n")
    print(f"Verified primary source evidence: {target}")
