"""FastAPI wrapper of XTTS v2: copied into the venv when the bundle is set up
   and used in the Docker container too (the same code). It serves the OpenAI
   endpoint /v1/audio/speech (the Core posts JSON {input, voice, language,
   speed}). `voice` names one of XTTS v2's built-in speakers; an empty or
   unknown one takes the first speaker.

   The model's files lie in the hub cache at the node's models root (HF_HOME
   on both roads), fetched before the server answers on its port."""

import os
import tempfile

# XTTS v2 jest na licencji CPML — coqui-tts pyta interaktywnie o zgode przez
# input() przy ladowaniu modelu, co w procesie bez TTY rzuca EOFError. Env
# COQUI_TOS_AGREED=1 akceptuje licencje bez promptu. MUSI byc przed importem TTS.
os.environ.setdefault("COQUI_TOS_AGREED", "1")

import torch
from fastapi import FastAPI, HTTPException
from fastapi.responses import Response
from pydantic import BaseModel
from typing import Optional
from huggingface_hub import snapshot_download
from TTS.api import TTS

# The tile's repository (MODEL) and the files XTTS loads of it.
MODEL = os.environ.get("MODEL") or "coqui/XTTS-v2"
MODEL_FILES = ["config.json", "model.pth", "vocab.json", "speakers_xtts.pth"]
MODEL_DIR = snapshot_download(MODEL, allow_patterns=MODEL_FILES)
DEVICE = "cuda" if torch.cuda.is_available() else ("mps" if torch.backends.mps.is_available() else "cpu")

app = FastAPI(title="xtts-v2 TTS")
_tts = None


def get_tts():
    global _tts
    if _tts is None:
        _tts = TTS(
            model_path=MODEL_DIR,
            config_path=os.path.join(MODEL_DIR, "config.json"),
        ).to(DEVICE)
    return _tts


def _speakers(tts_obj) -> list:
    """Lista wbudowanych mowcow XTTS v2 (multi-dataset). Pusta dla modeli
    jedno-mowcowych."""
    try:
        mgr = tts_obj.synthesizer.tts_model.speaker_manager
        return list(mgr.speakers) if mgr and mgr.speakers else []
    except (AttributeError, TypeError):
        return []


class SpeechRequest(BaseModel):
    model: Optional[str] = "xtts-v2"
    input: str
    voice: Optional[str] = None
    response_format: Optional[str] = "wav"
    speed: Optional[float] = 1.0
    language: Optional[str] = "en"


@app.get("/v1/models")
def list_models():
    return {"object": "list", "data": [{"id": MODEL, "object": "model"}]}


@app.get("/healthz")
@app.get("/health")
def healthz():
    return {"status": "ok", "model": MODEL, "device": DEVICE}


@app.post("/v1/audio/speech")
@app.post("/audio/speech")
def speech(req: SpeechRequest) -> Response:
    if not req.input.strip():
        raise HTTPException(400, "pole 'input' jest puste")
    tts_obj = get_tts()
    speakers = _speakers(tts_obj)
    speaker = req.voice if (req.voice and req.voice in speakers) else (speakers[0] if speakers else None)
    lang = req.language or "en"
    try:
        kwargs = {"text": req.input, "language": lang, "speed": req.speed or 1.0}
        if speaker is not None:
            kwargs["speaker"] = speaker
        with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as out:
            tts_obj.tts_to_file(file_path=out.name, **kwargs)
            with open(out.name, "rb") as f:
                wav_bytes = f.read()
        os.unlink(out.name)
    except Exception as e:
        raise HTTPException(500, str(e)) from e
    return Response(content=wav_bytes, media_type="audio/wav")
