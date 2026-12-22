# =============================================================================
# Plik: server.py
# Opis: Maly FastAPI wrapper na NVIDIA NeMo Parakeet - eksponuje
#       OpenAI-compatible /v1/audio/transcriptions (multipart file upload).
#       Sidecar widzi to jako zwykly endpoint OpenAI i tlumaczy QUIC.
# =============================================================================

import io
import os
import tempfile
from typing import Optional

import soundfile as sf
from fastapi import FastAPI, UploadFile, Form, File
from fastapi.responses import JSONResponse
import nemo.collections.asr as nemo_asr


MODEL_NAME = os.environ.get("NEMO_MODEL", "nvidia/parakeet-tdt-0.6b-v3")

app = FastAPI()

# Lazy-load - pierwszy request przyciaga model
_asr_model: Optional["nemo_asr.models.ASRModel"] = None


def language_refusal(language: Optional[str]) -> Optional[JSONResponse]:
    """Refuses a language the model cannot be held to. Parakeet takes no
    language argument: the multilingual v3 identifies the language itself,
    so an explicit one is refused rather than silently answered in whatever
    it detected; the other checkpoints only ever produce English."""
    if not language or language == "auto":
        return None
    if "parakeet-tdt-0.6b-v3" in MODEL_NAME:
        code = "language_not_enforceable"
        message = (
            f"model {MODEL_NAME} detects the language itself and cannot be "
            f"held to '{language}'"
        )
    elif language.lower() == "en":
        return None
    else:
        code = "unsupported_language"
        message = f"model {MODEL_NAME} transcribes English only, not '{language}'"
    return JSONResponse(
        status_code=400,
        content={
            "error": {
                "message": message,
                "type": "invalid_request_error",
                "param": "language",
                "code": code,
            }
        },
    )


def get_model():
    global _asr_model
    if _asr_model is None:
        print(f"[parakeet] laduje model {MODEL_NAME}", flush=True)
        _asr_model = nemo_asr.models.ASRModel.from_pretrained(MODEL_NAME)
        _asr_model.eval()
        if hasattr(_asr_model, "to"):
            try:
                _asr_model.to("cuda")
            except Exception:
                pass
        print("[parakeet] model gotowy", flush=True)
    return _asr_model


@app.get("/health")
def health():
    return {"status": "ok"}


@app.get("/v1/models")
def list_models():
    return {"object": "list", "data": [{"id": MODEL_NAME, "object": "model"}]}


@app.post("/v1/audio/transcriptions")
async def transcribe(
    file: UploadFile = File(...),
    model: str = Form("parakeet"),
    language: Optional[str] = Form(None),
    response_format: Optional[str] = Form("json"),
):
    refusal = language_refusal(language)
    if refusal is not None:
        return refusal
    data = await file.read()
    # zapisz do tmp WAV zeby NeMo zjadl dowolny format
    with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tf:
        try:
            audio, sr = sf.read(io.BytesIO(data))
            sf.write(tf.name, audio, sr, subtype="PCM_16")
        except Exception:
            tf.write(data)
        path = tf.name

    try:
        hyps = get_model().transcribe([path])
        text = hyps[0] if isinstance(hyps, list) and hyps else ""
        if hasattr(text, "text"):
            text = text.text
    finally:
        try:
            os.unlink(path)
        except OSError:
            pass

    if response_format == "text":
        return text
    return JSONResponse({"text": text})
