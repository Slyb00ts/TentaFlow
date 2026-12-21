# ============ File: train_speech.py - Local supervised Whisper adaptation ============
# /// script
# requires-python = ">=3.12,<3.13"
# dependencies = ["torch==2.8.0", "transformers==4.56.2", "peft==0.17.1", "numpy==2.2.6", "scipy==1.17.1"]
# ///
import json
import random
import sys
import wave
from pathlib import Path

import numpy as np
import torch
from peft import LoraConfig, get_peft_model
from transformers import WhisperForConditionalGeneration, WhisperProcessor


def train(root, base, epochs, language, output):
    torch.manual_seed(42)
    random.seed(42)
    device = "cuda" if torch.cuda.is_available() else "mps" if torch.backends.mps.is_available() else "cpu"
    processor = WhisperProcessor.from_pretrained(base, language=language, task="transcribe")
    model = WhisperForConditionalGeneration.from_pretrained(base, use_safetensors=True)
    model.config.use_cache = False
    model = get_peft_model(model, LoraConfig(r=8, lora_alpha=16, target_modules=["q_proj", "v_proj"]))
    model.to(device).train()
    optimizer = torch.optim.AdamW((p for p in model.parameters() if p.requires_grad), lr=1e-4)
    rows = [json.loads(line) for line in (root / "train.jsonl").read_text(encoding="utf-8").splitlines()]
    if not rows:
        raise ValueError("No approved samples")
    for epoch in range(epochs):
        random.shuffle(rows)
        loss_sum = 0.0
        for row in rows:
            with wave.open(str(root / row["audio_filepath"])) as audio:
                if audio.getframerate() != 16000 or audio.getnchannels() != 1 or audio.getsampwidth() != 2:
                    raise ValueError("Expected 16 kHz mono PCM16")
                pcm = np.frombuffer(audio.readframes(audio.getnframes()), dtype="<i2").astype(np.float32) / 32768
            if len(pcm) > 480000:
                raise ValueError("Audio exceeds 30 seconds")
            features = processor.feature_extractor(pcm, sampling_rate=16000, return_tensors="pt").input_features
            labels = processor.tokenizer(row["text"], return_tensors="pt").input_ids[:, 1:]
            if labels.shape[1] > model.config.max_target_positions:
                raise ValueError("Transcript too long for sample " + row["audio_filepath"])
            optimizer.zero_grad(set_to_none=True)
            loss = model(input_features=features.to(device), labels=labels.to(device)).loss
            if not torch.isfinite(loss):
                raise ValueError("Non-finite training loss")
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0)
            optimizer.step()
            loss_sum += loss.item()
        print(json.dumps({"epoch": epoch + 1, "loss": loss_sum / len(rows)}), flush=True)
    model.save_pretrained(output, safe_serialization=True)
    processor.save_pretrained(output)


if __name__ == "__main__":
    train(Path(sys.argv[1]), sys.argv[2], int(sys.argv[3]), sys.argv[4], Path(sys.argv[5]))
