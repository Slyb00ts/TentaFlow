# ============ File: train_speech.py - Local supervised Whisper adaptation ============
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["torch==2.8.0", "transformers==4.56.2", "peft==0.17.1", "numpy==2.2.6", "scipy==1.17.1"]
#
# [tool.uv]
# # Holds the libraries these five bring with them to what was published by that day.
# exclude-newer = "2026-02-24T00:00:00Z"
# ///
import json
import random
import sys
import wave
from importlib.metadata import version
from pathlib import Path

import numpy as np
import torch
from peft import LoraConfig, get_peft_model
from transformers import WhisperForConditionalGeneration, WhisperProcessor

LIBRARIES = ("torch", "transformers", "peft", "numpy", "scipy", "tokenizers", "safetensors")


class Stopped(Exception):
    """A reason the node can put into words itself, with the recording it concerns."""

    def __init__(self, code, clip):
        super().__init__(code)
        self.code = code
        self.clip = clip


def report(**line):
    print(json.dumps(line), flush=True)


def read_audio(path):
    with wave.open(str(path)) as audio:
        if audio.getframerate() != 16000 or audio.getnchannels() != 1 or audio.getsampwidth() != 2:
            raise ValueError("Expected 16 kHz mono PCM16")
        pcm = np.frombuffer(audio.readframes(audio.getnframes()), dtype="<i2").astype(np.float32) / 32768
    if len(pcm) > 480000:
        raise ValueError("Audio exceeds 30 seconds")
    return pcm


def train(root, base, revision, epochs, language, seed):
    torch.manual_seed(seed)
    random.seed(seed)
    np.random.seed(seed)
    # Some operations have no repeatable form on a GPU; those run as they are instead of failing.
    torch.use_deterministic_algorithms(True, warn_only=True)
    device = "cuda" if torch.cuda.is_available() else "mps" if torch.backends.mps.is_available() else "cpu"
    report(device=device, libraries={name: version(name) for name in LIBRARIES})
    weights = root / "base"
    processor = WhisperProcessor.from_pretrained(weights, language=language, task="transcribe", local_files_only=True)
    model = WhisperForConditionalGeneration.from_pretrained(weights, use_safetensors=True, local_files_only=True)
    rows = [json.loads(line) for line in (root / "train.jsonl").read_text(encoding="utf-8").splitlines()]
    if not rows:
        raise ValueError("No approved samples")
    # Found before the first step, not after an hour of training.
    for row in rows:
        row["labels"] = processor.tokenizer(row["text"], return_tensors="pt").input_ids[:, 1:]
        if row["labels"].shape[1] > model.config.max_target_positions:
            raise Stopped("transcript_too_long", row["id"])
    model.config.use_cache = False
    # The adapter names the public model it belongs to, never the directory it was loaded from.
    model.config.name_or_path = model.name_or_path = base
    model = get_peft_model(
        model, LoraConfig(r=8, lora_alpha=16, target_modules=["q_proj", "v_proj"]), revision=revision)
    model.to(device).train()
    optimizer = torch.optim.AdamW((p for p in model.parameters() if p.requires_grad), lr=1e-4)
    for epoch in range(epochs):
        random.shuffle(rows)
        loss_sum = 0.0
        for row in rows:
            pcm = read_audio(root / row["audio_filepath"])
            features = processor.feature_extractor(pcm, sampling_rate=16000, return_tensors="pt").input_features
            optimizer.zero_grad(set_to_none=True)
            loss = model(input_features=features.to(device), labels=row["labels"].to(device)).loss
            if not torch.isfinite(loss):
                raise ValueError("Non-finite training loss")
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            optimizer.step()
            loss_sum += loss.item()
        report(epoch=epoch + 1, loss=loss_sum / len(rows))
    model.save_pretrained(root / "adapter", safe_serialization=True, save_embedding_layers=False)
    processor.save_pretrained(root / "adapter")


if __name__ == "__main__":
    try:
        train(Path(sys.argv[1]), sys.argv[2], sys.argv[3], int(sys.argv[4]), sys.argv[5], int(sys.argv[6]))
    except Stopped as stop:
        report(stopped=stop.code, id=stop.clip)
        sys.exit(1)
    except Exception as error:
        # The message of a library may quote a transcript or a path, so only its kind goes out.
        full = isinstance(error, torch.cuda.OutOfMemoryError) or "out of memory" in str(error)
        report(stopped="out_of_memory" if full else type(error).__name__)
        sys.exit(1)
