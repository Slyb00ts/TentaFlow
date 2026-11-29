# =============================================================================
# Plik: server.py
# Opis: FastAPI server rerankingu dla Qwen3-Reranker na MLX (Apple Silicon).
#       Qwen3-Reranker ocenia pare (query, document) jako klasyfikacje yes/no:
#       budujemy prompt instrukcyjny, liczymy logity ostatniej pozycji i bierzemy
#       softmax po tokenach "yes"/"no". Wystawia OpenAI-compatible /v1/rerank.
# =============================================================================

import os

import mlx.core as mx
import mlx.nn as nn
from fastapi import FastAPI
from mlx_lm import load
from mlx.utils import tree_flatten
from pydantic import BaseModel

MODEL = os.environ.get("MODEL", "Qwen/Qwen3-Reranker-0.6B")
SERVED_MODEL_NAME = os.environ.get("SERVED_MODEL_NAME", MODEL)

# Format promptu Qwen3-Reranker (system + user + assistant z pustym <think>).
_PREFIX = (
    "<|im_start|>system\nJudge whether the Document meets the requirements "
    'based on the Query and the Instruct provided. Note that the answer can only '
    'be "yes" or "no".<|im_end|>\n<|im_start|>user\n'
)
_SUFFIX = "<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"
# Instrukcja z karty modelu ("web search query") nasyca wyniki przy pasazach z
# jednego dokumentu: 34 z 50 fragmentow dwoch ustaw dostawalo >= 0.9, bo
# wszystkie sa "na temat". Reranker w RAG ma odroznic fragment niosacy fakty
# od fragmentu o tym samym temacie.
_DEFAULT_INSTRUCTION = (
    "Given a question about a document collection, judge whether the passage "
    "contains the specific facts needed to answer the question. A passage that "
    "only shares the topic does not qualify."
)

# Reranker czyta z modelu jedna pare logitow (yes/no), wiec znosi 4 bity bez
# zmiany kolejnosci fragmentow, a wariant 4B w pelnej precyzji to 8 GB obok
# innych modeli wezla. Maly 0.6B zostaje w pelnej precyzji.
_QUANTIZE_ABOVE_PARAMS = 2_000_000_000
# Bufory MLX rosna z kazda nowa dlugoscia wejscia; przy 50 fragmentach roznej
# dlugosci proces 4B byl ubijany przez system w trakcie jednego zapytania.
_CACHE_LIMIT_BYTES = 1 << 30
# Dluzszy dokument jest przycinany: koszt uwagi rosnie z kwadratem dlugosci.
_MAX_TOKENS = 4096

app = FastAPI()
_model, _tokenizer = load(MODEL, lazy=True)
if sum(v.size for _, v in tree_flatten(_model.parameters())) > _QUANTIZE_ABOVE_PARAMS:
    nn.quantize(_model, group_size=64, bits=4)
mx.eval(_model.parameters())
mx.set_cache_limit(_CACHE_LIMIT_BYTES)
_yes_id = _tokenizer.encode("yes")[-1]
_SUFFIX_IDS = _tokenizer.encode(_SUFFIX, add_special_tokens=False)
_no_id = _tokenizer.encode("no")[-1]


class RerankDocument(BaseModel):
    text: str


class RerankRequest(BaseModel):
    query: str
    documents: list
    top_n: int | None = None
    model: str | None = None
    instruction: str | None = None


def _doc_text(doc) -> str:
    return doc.get("text", "") if isinstance(doc, dict) else str(doc)


def _score(query: str, document: str, instruction: str) -> float:
    body = f"<Instruct>: {instruction}\n<Query>: {query}\n<Document>: {document}"
    ids = _tokenizer.encode(_PREFIX + body)[:_MAX_TOKENS] + _SUFFIX_IDS
    logits = _model(mx.array([ids]))[0, -1, :]
    pair = mx.softmax(mx.array([logits[_no_id], logits[_yes_id]]))
    return float(pair[1])


@app.get("/health")
def health():
    return {"status": "ok", "model": SERVED_MODEL_NAME}


@app.post("/v1/rerank")
@app.post("/rerank")
def rerank(req: RerankRequest):
    instruction = req.instruction or _DEFAULT_INSTRUCTION
    scored = [
        {"index": i, "relevance_score": _score(req.query, _doc_text(d), instruction)}
        for i, d in enumerate(req.documents)
    ]
    scored.sort(key=lambda r: r["relevance_score"], reverse=True)
    if req.top_n is not None:
        scored = scored[: req.top_n]
    return {"model": SERVED_MODEL_NAME, "results": scored}
