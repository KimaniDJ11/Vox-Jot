"""Prepared models render all chunks; no load, source patch or output repair."""

from pathlib import Path
import io
import wave

from vox_jot_mlx_tts import generation as algorithms


def voices(prepared):
    model = prepared.model
    values = getattr(model, "voices", None)
    if isinstance(values, dict):
        return sorted(str(key) for key in values)
    if isinstance(values, (list, tuple)):
        return sorted(str(key) for key in values)
    return []


def render(prepared, options):
    model, model_type = prepared.model, prepared.kind
    name = Path(options.model).name.lower()
    if model_type == "lfm_audio":
        audio, rate = algorithms.generate_lfm_audio(model, options)
    elif model_type == "voxcpm2":
        audio, rate = algorithms.generate_voxcpm2_audio(model, options)
    else:
        reference, transcript = options.ref_audio, options.ref_text
        if (
            algorithms.needs_bundled_conditioning_prompt(model_type, name)
            and not reference
        ):
            fallback = algorithms.bundled_csm_prompt()
            if not fallback:
                raise ValueError("The bundled conditioning prompt is missing.")
            reference, transcript = fallback
        if reference and not Path(reference).is_file():
            raise FileNotFoundError(
                "The voice reference is missing. Select the profile again."
            )
        ref_audio = (
            algorithms.load_reference_audio(model, model_type, reference)
            if reference
            else None
        )
        kwargs = algorithms.build_generation_kwargs(
            model, options, ref_audio, transcript, reference, model_type
        )
        try:
            audio, rate = algorithms.generate_audio(model, options.text, kwargs)
        except Exception as exc:
            if (
                reference
                or not algorithms.is_empty_generation_error(exc)
                or not algorithms.supports_conditioning_retry(model_type, name)
            ):
                raise
            fallback = algorithms.bundled_csm_prompt()
            if not fallback:
                raise ValueError("The bundled conditioning prompt is missing.") from exc
            reference, transcript = fallback
            ref_audio = algorithms.load_reference_audio(model, model_type, reference)
            kwargs = algorithms.build_generation_kwargs(
                model, options, ref_audio, transcript, reference, model_type
            )
            audio, rate = algorithms.generate_audio(model, options.text, kwargs)
    return encode_wav(audio, rate)


def encode_wav(audio, rate):
    import numpy as np

    audio = np.asarray(audio)
    if audio.ndim == 1:
        audio = audio[:, None]
    if (
        audio.ndim != 2
        or not 1 <= audio.shape[1] <= 8
        or not 8000 <= int(rate) <= 192000
    ):
        raise ValueError("The model returned an unsupported audio format.")
    if audio.shape[0] == 0 or audio.shape[0] > int(rate) * 300:
        raise ValueError("The model did not return finite, bounded audio.")
    if audio.size * 2 + 44 > 64 * 1024 * 1024:
        raise ValueError("The model returned audio beyond its output limit.")
    if not np.isfinite(audio).all():
        raise ValueError("The model did not return finite audio.")
    if not np.any(audio):
        raise ValueError("The model returned silent audio.")
    # Own valid RIFF framing at creation; never repair a third-party WAV.
    pcm = np.rint(np.clip(audio, -1, 1) * 32767).astype("<i2")
    if not np.any(pcm):
        raise ValueError("The model returned audio below its output precision.")
    output = io.BytesIO()
    with wave.open(output, "wb") as writer:
        writer.setnchannels(audio.shape[1])
        writer.setsampwidth(2)
        writer.setframerate(int(rate))
        writer.writeframes(pcm.tobytes())
    return output.getvalue()
