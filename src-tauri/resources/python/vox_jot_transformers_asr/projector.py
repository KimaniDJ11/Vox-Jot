"""Vox-owned Granite window batching over the unchanged trained components."""

import math
from vox_jot_torch_guards import import_guarded_torch

torch = import_guarded_torch()


class GraniteAudioProjector(torch.nn.Module):
    """Every encoder window has its own explicit QFormer query batch.

    The trained query, QFormer and linear projection are retained. The former
    forward depends on implicit cross-attention broadcasting of a singleton
    query batch, which the current QFormer does not preserve. This module owns
    the complete window/pad/query/reshape boundary and has no legacy fallback.
    """

    def __init__(self, trained):
        super().__init__()
        self.window_size, self.downsample_rate = trained.window_size, trained.downsample_rate
        if self.window_size <= 0 or self.downsample_rate <= 0 or self.window_size % self.downsample_rate:
            raise ValueError("Granite requires a complete canonical projector window.")
        self.num_queries = self.window_size // self.downsample_rate
        if trained.query.ndim != 3 or trained.query.shape[:2] != (1, self.num_queries):
            raise ValueError("Granite's trained projector queries do not match its windows.")
        self.query, self.qformer, self.linear = trained.query, trained.qformer, trained.linear
        self.train(trained.training)

    def forward(self, hidden_states):
        if hidden_states.ndim != 3 or hidden_states.shape[0] < 1 or hidden_states.shape[1] < 1:
            raise ValueError("Granite requires non-empty batched encoder frames.")
        batch_size, frames, features = hidden_states.shape
        windows = math.ceil(frames / self.window_size)
        padded = torch.nn.functional.pad(hidden_states, (0, 0, 0, windows * self.window_size - frames))
        blocks = padded.reshape(batch_size * windows, self.window_size, features)
        queries = self.query.expand(batch_size * windows, -1, -1)
        output = self.qformer(
            query_embeds=queries, encoder_hidden_states=blocks,
            encoder_attention_mask=None, return_dict=True,
        ).last_hidden_state
        if output.shape[:2] != (batch_size * windows, self.num_queries):
            raise RuntimeError("Granite did not return every projected audio window.")
        return self.linear(output.reshape(batch_size, windows * self.num_queries, output.shape[-1]))


def own_granite_projector(model):
    # Transfer the loaded parameter/modules once, before publishing the model.
    # The superseded projector instance/forward is no longer reachable.
    model.model.projector = GraniteAudioProjector(model.model.projector)
    return model
