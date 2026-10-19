"""MLX resource disposal shared by owned speech and transcription workers."""


def dispose_model():
    import gc
    import mlx.core as mx

    gc.collect()
    mx.clear_cache()
