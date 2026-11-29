# =============================================================================
# File: server.py
# Description: FastAPI reranking server for a RoBERTa cross-encoder
#   (sdadas/polish-reranker-roberta-v3). Every (query, document) pair is scored
#   on its own, so the number of documents is unbounded and the cost is linear.
#   Serves the OpenAI-compatible /v1/rerank.
# =============================================================================

import os

import torch
from fastapi import FastAPI
from pydantic import BaseModel
from transformers import AutoModelForSequenceClassification, AutoTokenizer

MODEL = os.environ.get("MODEL", "sdadas/polish-reranker-roberta-v3")
SERVED_MODEL_NAME = os.environ.get("SERVED_MODEL_NAME", MODEL)

_BATCH_SIZE = 16

if torch.cuda.is_available():
    _DEVICE = "cuda"
elif torch.backends.mps.is_available():
    _DEVICE = "mps"
else:
    _DEVICE = "cpu"
# Half precision moves a score by about 0.01 and never changed the order of the
# leading documents; a CPU has no fast half-precision kernels.
_DTYPE = torch.float32 if _DEVICE == "cpu" else torch.float16

app = FastAPI()
_tokenizer = AutoTokenizer.from_pretrained(MODEL)
_model = AutoModelForSequenceClassification.from_pretrained(MODEL, dtype=_DTYPE).to(_DEVICE).eval()
# The position table holds two reserved entries beside the usable length.
_MAX_TOKENS = _model.config.max_position_embeddings - 2


class RerankRequest(BaseModel):
    query: str
    documents: list
    top_n: int | None = None
    model: str | None = None


def _doc_text(doc) -> str:
    return doc.get("text", "") if isinstance(doc, dict) else str(doc)


def _scores(query: str, documents: list[str]) -> list[float]:
    # Documents of similar length share a batch: padding to the longest one of
    # an arbitrary batch would spend most of the work on padding.
    order = sorted(range(len(documents)), key=lambda i: len(documents[i]))
    scores = [0.0] * len(documents)
    for start in range(0, len(order), _BATCH_SIZE):
        batch = order[start : start + _BATCH_SIZE]
        tokens = _tokenizer(
            [query] * len(batch),
            [documents[i] for i in batch],
            padding=True,
            truncation=True,
            max_length=_MAX_TOKENS,
            return_tensors="pt",
        ).to(_DEVICE)
        with torch.no_grad():
            logits = _model(**tokens).logits.float().reshape(-1).tolist()
        for i, value in zip(batch, logits):
            scores[i] = value
    return scores


@app.get("/health")
def health():
    return {"status": "ok", "model": SERVED_MODEL_NAME}


@app.post("/v1/rerank")
@app.post("/rerank")
def rerank(req: RerankRequest):
    # The model card's contract: the raw logit is the score. It orders
    # documents; it is not a probability and has no fixed range.
    scores = _scores(req.query, [_doc_text(d) for d in req.documents])
    scored = [{"index": i, "relevance_score": s} for i, s in enumerate(scores)]
    scored.sort(key=lambda r: r["relevance_score"], reverse=True)
    if req.top_n is not None:
        scored = scored[: req.top_n]
    return {"model": SERVED_MODEL_NAME, "results": scored}
