# =============================================================================
# Plik: server.py
# Opis: Realny serwer treningowy LLM (Hugging Face). FastAPI wystawia /train,
#       /status/{job_id}, /health i pobranie artefaktu. Trening (SFT/LoRA/QLoRA/
#       DPO) biegnie w podprocesie torchrun; postęp raportowany przez
#       TrainerCallback do pliku statusu, który czyta serwer.
#       Model bazowy i nauczyciel są ładowane wyłącznie z podanego commitu
#       Hugging Face, a status powtarza commit i skrót wykonywanego żądania.
# Przykład: POST /train {"base_model":"Qwen/Qwen3.5-0.8B",
#           "base_revision":"<commit, 40 znaków>","method":"lora",
#           "objective":"sft","train_data":[{"text":"..."}],"output_dir":"/out"}
# =============================================================================

from __future__ import annotations

import hashlib
import json
import logging
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import traceback
import uuid
from dataclasses import dataclass
from fnmatch import fnmatch
from typing import Any, Optional

import torch
from datasets import Dataset
from fastapi import Depends, FastAPI, HTTPException, Request
from pydantic import BaseModel, Field, ValidationError
from transformers import (
    AutoModelForCausalLM,
    AutoTokenizer,
    BitsAndBytesConfig,
    TrainerCallback,
)

app = FastAPI(title="TentaFlow ML Training", version="1.0.0")

# The logger uvicorn sets up for the server, so these lines stand beside its own. In a worker they
# go to its `.train.log`.
LOG = logging.getLogger("uvicorn.error")

# What TentaFlow Core relies on from this number on: a job loads its base model and its teacher
# only from the commits it was given, runs exactly the request whose digest it repeats, and names
# the loaded commits in its status. Both sides change together (`CONTRACT` in train_llm.rs).
CONTRACT = 2

# Wszystkie artefakty muszą lądować pod jednym, zaufanym katalogiem. Dowolne
# `output_dir` z requestu jest sprowadzane do podkatalogu pod ARTIFACTS_ROOT,
# co odcina path traversal (np. "../../etc").
# Domyślnie kontener Dockera ustawia ARTIFACTS_ROOT=/out (zamontowany wolumen).
# W deployu NATYWNYM (python-bundle) /out nie istnieje i nie jest zapisywalny,
# więc fallback to katalog w HOME procesu serwisu (zapisywalny, trwały).
_DEFAULT_ARTIFACTS_ROOT = os.path.join(os.path.expanduser("~"), ".tentaflow", "ml-training-out")
ARTIFACTS_ROOT = os.path.realpath(os.environ.get("ARTIFACTS_ROOT") or _DEFAULT_ARTIFACTS_ROOT)
os.makedirs(ARTIFACTS_ROOT, exist_ok=True)

# Paski postępu tqdm (Trainer ORAZ datasets.map) piszą na stderr. Gdy supervisor
# zamknie/zapcha pipe → BrokenPipeError ubija trening na etapie _prepare_dataset.
# Wyłączamy je globalnie - postęp i loss raportujemy przez TrainerCallback do /status.
os.environ.setdefault("TQDM_DISABLE", "1")
os.environ.setdefault("HF_DATASETS_DISABLE_PROGRESS_BARS", "1")
try:
    import datasets as _datasets
    _datasets.disable_progress_bars()
except Exception:
    pass

# Zdalny kod modelu (custom architektury z HF) jest wyłączony domyślnie - to
# wykonywanie cudzego Pythona przy ładowaniu wag. Włącz świadomie przez env.
ALLOW_REMOTE_CODE = os.environ.get("ALLOW_REMOTE_CODE") == "1"

# Stan jobów żyje w pamięci procesu. Artefakty (adapter / merged model) lądują
# na dysku w `output_dir` (montowany wolumen), więc przeżywają restart serwera,
# ale metadane statusu nie - to świadomy wybór (job to byt runtime, nie trwały).
_JOBS: dict[str, "JobState"] = {}
_JOBS_LOCK = threading.Lock()

# Jeden trening naraz na proces. Trening LLM wysyca GPU/RAM - równoległe joby
# kończą się OOM. Slot jest zwalniany przez serwer gdy proces workera kończy się.
_TRAIN_SLOT = threading.Semaphore(1)

# Ile czekamy na czyste wyjście torchruna po SIGTERM, zanim wyślemy SIGKILL.
_CANCEL_GRACE_S = 30

# Trening biegnie jako PODPROCES `torchrun` (multi-GPU/multi-node DDP), nie wątek.
# Serwer śledzi proces + plik statusu pisany przez ranka 0; status czytamy z pliku.
# _PROCS: job_id -> {"proc", "status_path", "log_path", "released"}.
_PROCS: dict[str, dict[str, Any]] = {}

# Ustawiane TYLKO w trybie workera (podproces torchrun). W trybie serwera puste.
# Snapshot statusu pisze pierwsza ranga KAŻDEGO węzła do pliku swojego serwera.
_STATUS_FILE: Optional[str] = None
_RANK = int(os.environ.get("RANK", "0"))
_LOCAL_RANK = int(os.environ.get("LOCAL_RANK", "0"))

# Eksport (merge LoRA + konwersja GGUF) ma własny rejestr stanów i własny slot.
# Merge ładuje cały model bazowy do RAM, więc jeden eksport naraz na proces.
_EXPORTS: dict[str, "ExportState"] = {}
_EXPORTS_LOCK = threading.Lock()
_EXPORT_SLOT = threading.Semaphore(1)

# Katalog z narzędziami llama.cpp (skrypt convert_hf_to_gguf.py + gguf-py/).
# Nadpisywalny przez env; fallback do cache native-libs TentaFlow.
LLAMA_CPP_DIR = os.environ.get("LLAMA_CPP_DIR") or os.path.expanduser(
    "~/.cache/tentaflow-native-libs/src/llama.cpp"
)

# Typy produkowane wprost przez convert_hf_to_gguf.py (bez kwantyzacji K).
_CONVERT_OUTTYPES = ("f16", "q8_0")
# Typy K-quant wymagające binarki llama-quantize (konwersja f16 → docelowy typ).
# Klucz = wartość API (lowercase), wartość = nazwa typu dla llama-quantize.
_QUANTIZE_OUTTYPES = {
    "q2_k": "Q2_K",
    "q3_k_m": "Q3_K_M",
    "q4_k_s": "Q4_K_S",
    "q4_k_m": "Q4_K_M",
    "q5_k_m": "Q5_K_M",
    "q6_k": "Q6_K",
}
# Eksport MLX/safetensors: scalony model HF (LoRA→base) bez konwersji GGUF -
# silnik MLX na Apple ładuje go wprost.
_SAFETENSORS_OUTTYPES = ("mlx", "safetensors")
_ALLOWED_OUTTYPES = _CONVERT_OUTTYPES + tuple(_QUANTIZE_OUTTYPES) + _SAFETENSORS_OUTTYPES


def _find_quantize_bin() -> Optional[str]:
    """Lokalizuje binarkę llama-quantize: env LLAMA_QUANTIZE_BIN, potem typowe
    katalogi build pod LLAMA_CPP_DIR. None gdy brak (K-quant niedostępny)."""
    env_bin = os.environ.get("LLAMA_QUANTIZE_BIN")
    if env_bin and os.path.exists(env_bin):
        return env_bin
    for sub in ("build-quantize/bin", "build/bin", "build-quantize", "build"):
        cand = os.path.join(LLAMA_CPP_DIR, sub, "llama-quantize")
        if os.path.exists(cand):
            return cand
    return None


def _sanitize_output_dir(output_dir: str) -> str:
    """Sprowadza dowolne `output_dir` do bezpiecznej ścieżki pod ARTIFACTS_ROOT.

    Path traversal (`..`, ścieżki absolutne wskazujące poza root) jest odcinany
    przez porównanie realpath z ARTIFACTS_ROOT. Zwraca znormalizowaną ścieżkę
    docelową albo rzuca ValueError.
    """
    if not output_dir or not output_dir.strip():
        raise ValueError("output_dir must be a non-empty string")
    # Ścieżkę z requestu traktujemy jako względną do roota (wiodący "/" ignorujemy),
    # żeby klient nie mógł wskazać dowolnego miejsca w systemie plików.
    relative = output_dir.lstrip("/")
    # A client may pass a path already rooted at ARTIFACTS_ROOT (e.g. "/out/run1");
    # strip that leading component so it does not nest as "/out/out/run1".
    root_name = os.path.basename(ARTIFACTS_ROOT.rstrip("/"))
    if root_name and (relative == root_name or relative.startswith(root_name + "/")):
        relative = relative[len(root_name):].lstrip("/")
    if not relative:
        raise ValueError("output_dir must name a subdirectory under the artifacts root")
    candidate = os.path.realpath(os.path.join(ARTIFACTS_ROOT, relative))
    root_prefix = ARTIFACTS_ROOT + os.sep
    if candidate != ARTIFACTS_ROOT and not candidate.startswith(root_prefix):
        raise ValueError("output_dir escapes the artifacts root")
    return candidate


def _pick_device() -> str:
    """Runtime device (cross-platform): cuda (Linux/Windows GPU) > mps (Apple
    Metal) > cpu. QLoRA/bitsandbytes tylko na cuda; mps/cpu degraduja do LoRA fp32."""
    if torch.cuda.is_available():
        return "cuda"
    mps = getattr(torch.backends, "mps", None)
    if mps is not None and mps.is_available():
        return "mps"
    return "cpu"


_DEVICE = _pick_device()


def _supports_bf16() -> bool:
    """bf16 tylko na CUDA Ampere+. mps/cpu -> False (fp32; fp16 niestabilny w treningu)."""
    return _DEVICE == "cuda" and torch.cuda.is_bf16_supported()


def _compute_dtype():  # noqa: ANN201
    """Dtype ladowania modelu: cuda -> bf16/fp16, mps/cpu -> fp32 (bezpieczny trening)."""
    if _DEVICE == "cuda":
        return torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16
    return torch.float32


# A Hugging Face repository, never a path of this machine, and a commit, never a branch or a tag:
# only these two together always name the same files.
_REPOSITORY = r"^[A-Za-z0-9_][A-Za-z0-9_.-]*(/[A-Za-z0-9_][A-Za-z0-9_.-]*)?$"
_COMMIT = r"^[0-9a-f]{40}$"

# What a model is loaded from. Weights in other formats would only take disk space and time.
_MODEL_FILES = ("*.json", "*.safetensors", "*.model", "*.txt", "*.tiktoken", "*.jinja", "*.py")
_TORCH_FILES = ("pytorch_model*.bin",)
_SKIPPED_FILES = ("*/*", "consolidated*")


class JobError(Exception):
    """A failure whose text is written here, so a client may read it."""


class OriginError(JobError):
    """The job cannot run on exactly the data or the model version it was given."""


def _failure(work: str, exc: BaseException) -> str:
    """What a client may learn about a failure. The message of a library can quote records, inputs
    and paths, so neither the client nor the log gets it: the log has its type and the places it
    passed through."""
    if isinstance(exc, JobError):
        reason = str(exc)
    # Metal has no type of its own for this, only these words.
    elif isinstance(exc, torch.cuda.OutOfMemoryError) or "MPS backend out of memory" in str(exc):
        reason = f"{work} ran out of memory"
    else:
        reason = f"{work} failed ({type(exc).__name__})"
    traceback.print_tb(exc.__traceback__)
    LOG.error("%s", reason)
    return reason


def _content_id(path: str, git: bool) -> str:
    """The identity a commit gives a file: the git blob id, or SHA-256 for a file kept in LFS."""
    seed = hashlib.sha1(usedforsecurity=False) if git else hashlib.sha256()
    if git:
        seed.update(b"blob %d\0" % os.path.getsize(path))
    with open(path, "rb") as fh:
        return hashlib.file_digest(fh, lambda: seed).hexdigest()


def _check_files(repo: str, revision: str, root: str) -> None:
    """Compares every file a model is loaded from with the identity its commit gives it. The cache
    outlives jobs, so a damaged or replaced file would otherwise pass for the recorded version."""
    listed: Optional[dict[str, str]] = None
    for name in sorted(os.listdir(root)):
        path = os.path.join(root, name)
        if not any(fnmatch(name, pattern) for pattern in _MODEL_FILES + _TORCH_FILES):
            continue
        if os.path.islink(path):
            expected = os.path.basename(os.readlink(path))
        else:
            # A cache without links (Windows) does not keep the identities, the Hub repeats them.
            if listed is None:
                from huggingface_hub import HfApi

                listed = {
                    item.path: item.lfs.sha256 if item.lfs else item.blob_id
                    for item in HfApi().list_repo_tree(repo, revision=revision)
                    if hasattr(item, "blob_id")
                }
            expected = listed.get(name, "")
        if len(expected) not in (40, 64) or expected != _content_id(path, len(expected) == 40):
            raise OriginError(f"{name} of {repo} differs from revision {revision}")


def _pinned(repo: str, revision: str) -> str:
    """Directory with the model as it is in exactly this commit. Everything is loaded from it, so
    nothing asks the Hub again for what a branch points at now."""
    from huggingface_hub import snapshot_download

    try:
        root = snapshot_download(
            repo,
            revision=revision,
            allow_patterns=list(_MODEL_FILES),
            ignore_patterns=list(_SKIPPED_FILES),
        )
        if not any(name.endswith(".safetensors") for name in os.listdir(root)):
            snapshot_download(
                repo,
                revision=revision,
                allow_patterns=list(_TORCH_FILES),
                ignore_patterns=list(_SKIPPED_FILES),
            )
        if os.path.basename(root) != revision:
            raise OriginError(f"{repo} answered with another commit than {revision}")
        # Every rank of a node reads the same files, so one of them checks for all. A refusal ends
        # its process and torchrun stops the others.
        if _LOCAL_RANK == 0:
            _check_files(repo, revision, root)
    except OriginError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise OriginError(
            f"revision {revision} of {repo} is not available ({type(exc).__name__})"
        ) from exc
    # transformers would follow an adapter to its own base model and load that one unpinned.
    if os.path.exists(os.path.join(root, "adapter_config.json")):
        raise OriginError(f"{repo} is an adapter of another model")
    if ALLOW_REMOTE_CODE:
        for name in ("config.json", "tokenizer_config.json"):
            path = os.path.join(root, name)
            if os.path.exists(path):
                with open(path, encoding="utf-8") as fh:
                    if "--" in json.dumps(json.load(fh).get("auto_map")):
                        raise OriginError(f"{repo} runs code of another repository")
    return root


@dataclass
class JobState:
    job_id: str
    status: str = "running"  # running | succeeded | failed | cancelled
    step: int = 0
    total_steps: int = 0
    train_loss: Optional[float] = None
    eval_loss: Optional[float] = None
    # The same measure of the model as it was before the first step.
    base_eval_loss: Optional[float] = None
    error: Optional[str] = None
    artifact_path: Optional[str] = None
    # SHA-256 of the request body this job runs, and the commits its models were loaded from.
    request_sha256: Optional[str] = None
    base_revision: Optional[str] = None
    teacher_revision: Optional[str] = None
    # Żądanie anulowania (`POST /cancel/{job_id}`) - reaper wie, że rc procesu
    # torchrun opisuje ubicie, nie awarię.
    cancel_requested: bool = False

    def snapshot(self) -> dict[str, Any]:
        return {
            "job_id": self.job_id,
            "status": self.status,
            "step": self.step,
            "total_steps": self.total_steps,
            "train_loss": self.train_loss,
            "eval_loss": self.eval_loss,
            "base_eval_loss": self.base_eval_loss,
            "error": self.error,
            "artifact_path": self.artifact_path,
            "request_sha256": self.request_sha256,
            "base_revision": self.base_revision,
            "teacher_revision": self.teacher_revision,
        }


@dataclass
class ExportState:
    export_id: str
    status: str = "running"  # running | succeeded | failed
    gguf_path: Optional[str] = None
    size_bytes: Optional[int] = None
    error: Optional[str] = None

    def snapshot(self) -> dict[str, Any]:
        return {
            "export_id": self.export_id,
            "status": self.status,
            "gguf_path": self.gguf_path,
            "size_bytes": self.size_bytes,
            "error": self.error,
        }


class ExportRequest(BaseModel):
    adapter_path: str
    # The base model the adapter was trained on: merging it with other weights gives another model.
    base_model: str = Field(pattern=_REPOSITORY)
    base_revision: str = Field(pattern=_COMMIT)
    outtype: str = "f16"  # f16 | q8_0
    export_id: Optional[str] = None


class Hyperparams(BaseModel):
    epochs: float = Field(default=3.0, ge=1.0, le=50.0)
    lr: float = Field(default=2e-4, gt=0.0, le=1.0)
    batch_size: int = Field(default=1, ge=1, le=64)
    grad_accum: int = Field(default=8, ge=1, le=64)
    lora_r: int = Field(default=16, ge=1, le=256)
    lora_alpha: int = Field(default=32, ge=1, le=1024)
    lora_dropout: float = Field(default=0.05, ge=0.0, lt=1.0)
    max_seq_len: int = Field(default=1024, ge=8, le=8192)


class DistConfig(BaseModel):
    """Konfiguracja treningu rozproszonego (multi-GPU / multi-rig). Dla single-node
    multi-GPU wystarczy nnodes=1 (torchrun --standalone). Multi-rig: nnodes>1 +
    node_rank per węzeł + wspólny master_addr/master_port (rendezvous c10d)."""
    nnodes: int = Field(default=1, ge=1, le=64)
    node_rank: int = Field(default=0, ge=0, le=63)
    # GPU na ten węzeł (None → wszystkie dostępne lokalnie).
    nproc_per_node: Optional[int] = Field(default=None, ge=1, le=64)
    master_addr: str = ""
    master_port: int = Field(default=29500, ge=1024, le=65535)
    # Wspólny identyfikator rendezvous dla WSZYSTKICH węzłów jednego treningu
    # (zwykle run_id z ML Studio). Bez wspólnego rdzv_id węzły nie spięłyby się.
    rdzv_id: Optional[str] = None


class TrainRequest(BaseModel):
    job_id: Optional[str] = None
    base_model: str = Field(pattern=_REPOSITORY)
    base_revision: str = Field(pattern=_COMMIT)
    train_data: list[dict[str, Any]] = Field(min_length=1)
    eval_data: Optional[list[dict[str, Any]]] = None
    method: str = "lora"  # lora | qlora | dora | full
    objective: str = "sft"  # sft | dpo | kd
    # KD (knowledge distillation): repo-id modelu-nauczyciela (zwykle większy,
    # mocniejszy). Wymagane gdy objective=="kd"; ignorowane dla sft/dpo.
    teacher_model: Optional[str] = Field(default=None, pattern=_REPOSITORY)
    teacher_revision: Optional[str] = Field(default=None, pattern=_COMMIT)
    hyperparams: Hyperparams = Field(default_factory=Hyperparams)
    output_dir: str
    merge_adapter: bool = False
    # Multi-GPU na TYM węźle (None → wszystkie GPU). Skrót dla single-node.
    num_gpus: Optional[int] = Field(default=None, ge=1, le=64)
    # Trening rozproszony (multi-rig). None → single-node (num_gpus decyduje).
    dist: Optional[DistConfig] = None


def _update(job_id: str, **changes: Any) -> None:
    with _JOBS_LOCK:
        st = _JOBS.get(job_id)
        if st is None:
            return
        for key, value in changes.items():
            setattr(st, key, value)
        snap = st.snapshot()
    # W trybie workera flush snapshotu do pliku statusu (czyta go serwer). Pisze
    # pierwsza ranga każdego węzła: serwer węzła bez rangi 0 też musi wiedzieć,
    # czym skończył się jego udział, inaczej uzna udany trening za błąd.
    if _STATUS_FILE and _LOCAL_RANK == 0:
        try:
            tmp = f"{_STATUS_FILE}.tmp"
            with open(tmp, "w", encoding="utf-8") as fh:
                json.dump(snap, fh)
            os.replace(tmp, _STATUS_FILE)
        except Exception:  # noqa: BLE001
            pass


class ProgressCallback(TrainerCallback):
    """Mostek między Trainerem a globalnym słownikiem statusów."""

    def __init__(self, job_id: str) -> None:
        self.job_id = job_id

    def on_train_begin(self, args, state, control, **kwargs):  # noqa: ANN001
        _update(self.job_id, total_steps=int(state.max_steps))

    def on_step_end(self, args, state, control, **kwargs):  # noqa: ANN001
        _update(self.job_id, step=int(state.global_step))

    def on_log(self, args, state, control, logs=None, **kwargs):  # noqa: ANN001
        if not logs:
            return
        changes: dict[str, Any] = {}
        # Per-krok Trainer loguje {"loss": ...}; podsumowanie po treningu
        # {"train_loss": ...} (inny klucz). Łapiemy oba, żeby także krótkie
        # przebiegi (mało kroków) raportowały train_loss do /status i krzywej.
        if "loss" in logs:
            changes["train_loss"] = float(logs["loss"])
        elif "train_loss" in logs:
            changes["train_loss"] = float(logs["train_loss"])
        if "eval_loss" in logs:
            measured = "eval_loss" if state.global_step else "base_eval_loss"
            changes[measured] = float(logs["eval_loss"])
        for name, loss in changes.items():
            # No model worth keeping comes out of it, and JSON has no such number.
            if not math.isfinite(loss):
                raise JobError(f"{name} is not a finite number (step {int(state.global_step)})")
        if changes:
            _update(self.job_id, **changes)


def _format_record(record: dict[str, Any], tokenizer) -> str:  # noqa: ANN001
    """Sprowadza heterogeniczny rekord do pojedynczego stringa treningowego.

    Obsługiwane kształty: {text}, {prompt,response}, {messages:[{role,content}]}.
    Dla `messages` używamy chat template tokenizera, gdy jest dostępny - inaczej
    spłaszczamy do "role: content". To samo formatowanie stosuje się do SFT.
    """
    if "text" in record:
        return str(record["text"])

    if "messages" in record:
        messages = record["messages"]
        if getattr(tokenizer, "chat_template", None):
            return tokenizer.apply_chat_template(
                messages, tokenize=False, add_generation_prompt=False
            )
        return "\n".join(f"{m.get('role', '')}: {m.get('content', '')}" for m in messages)

    # prompt+response ORAZ question+answer (format datasetu destylacji ML Studio) -
    # oba mapuja sie na pare user/assistant (chat template gdy dostepny).
    pr_keys = ("prompt", "response") if ("prompt" in record and "response" in record) else None
    if pr_keys is None and "question" in record and "answer" in record:
        pr_keys = ("question", "answer")
    if pr_keys is not None:
        prompt = record[pr_keys[0]]
        response = record[pr_keys[1]]
        if getattr(tokenizer, "chat_template", None):
            return tokenizer.apply_chat_template(
                [
                    {"role": "user", "content": prompt},
                    {"role": "assistant", "content": response},
                ],
                tokenize=False,
                add_generation_prompt=False,
            )
        return f"{prompt}\n{response}"

    raise JobError(
        "record must contain one of: 'text', 'prompt'+'response', "
        "'question'+'answer', or 'messages'"
    )


def _lora_config(hp: Hyperparams, use_dora: bool = False):  # noqa: ANN001
    from peft import LoraConfig

    return LoraConfig(
        r=hp.lora_r,
        lora_alpha=hp.lora_alpha,
        lora_dropout=hp.lora_dropout,
        bias="none",
        task_type="CAUSAL_LM",
        # DoRA = LoRA z dekompozycją wagi na magnitudę+kierunek (use_dora=True).
        # Wyższa wierność kosztem nieco wolniejszego treningu; ten sam adapter.
        use_dora=use_dora,
        # Brak jawnej listy → peft wybiera wszystkie projekcje liniowe poza
        # output head (target_modules="all-linear"), co działa dla Qwen/Llama
        # bez ręcznego mapowania nazw per architektura.
        target_modules="all-linear",
    )


def _peft_config_for(req: TrainRequest):  # noqa: ANN001
    """Zwraca peft config dla metody: full→None, dora→LoRA+use_dora, lora/qlora→LoRA."""
    if req.method == "full":
        return None
    return _lora_config(req.hyperparams, use_dora=req.method == "dora")


def _load_tokenizer(base_model: str):  # noqa: ANN001
    tokenizer = AutoTokenizer.from_pretrained(
        base_model, trust_remote_code=ALLOW_REMOTE_CODE
    )
    # Qwen/Llama często nie mają pad_token - bez tego collator/padding pada.
    if tokenizer.pad_token is None:
        tokenizer.pad_token = tokenizer.eos_token
    return tokenizer


def _attn_impl() -> str:
    """Flash Attention 2 gdy pakiet `flash_attn` jest dostępny - inaczej `sdpa`
    (wbudowany w PyTorch fused attention, też szybki). FA2 wymaga GPU bf16/fp16."""
    if not torch.cuda.is_available():
        return "eager"
    try:
        import flash_attn  # noqa: F401

        return "flash_attention_2"
    except Exception:  # noqa: BLE001
        return "sdpa"


def _load_model(base_model: str, method: str):  # noqa: ANN001
    """Ładuje model bazowy. QLoRA → 4-bit nf4 + double quant; reszta → bf16/fp16.
    Pod DDP (torchrun) każda ranga ładuje na SWÓJ GPU (LOCAL_RANK)."""
    compute_dtype = _compute_dtype()
    common = dict(
        trust_remote_code=ALLOW_REMOTE_CODE,
        attn_implementation=_attn_impl(),
    )
    if method == "qlora" and _DEVICE == "cuda":
        bnb = BitsAndBytesConfig(
            load_in_4bit=True,
            bnb_4bit_quant_type="nf4",
            bnb_4bit_use_double_quant=True,
            bnb_4bit_compute_dtype=compute_dtype,
        )
        # QLoRA przypina skwantyzowane wagi do JEDNEGO GPU przy ładowaniu. Pod DDP
        # każda ranga musi użyć SWOJEJ karty (LOCAL_RANK), inaczej wszystkie wejdą
        # na GPU0. `device_map="auto"` shardowałby na meta-tensory i psuł trening.
        model = AutoModelForCausalLM.from_pretrained(
            base_model,
            quantization_config=bnb,
            device_map={"": _LOCAL_RANK},
            **common,
        )
        from peft import prepare_model_for_kbit_training

        # torchrun always wraps the model in DDP, and DDP refuses the reentrant
        # checkpointing peft turns on by default: training dies at step 0 with
        # "Expected to mark a variable ready only once".
        model = prepare_model_for_kbit_training(
            model, gradient_checkpointing_kwargs={"use_reentrant": False}
        )
        return model
    # LoRA / full: load on CPU (no device_map → no meta tensors); the Trainer
    # moves the model to the per-rank GPU itself. `device_map="auto"` here triggers
    # "Cannot copy out of meta tensor" during training.
    return AutoModelForCausalLM.from_pretrained(
        base_model, torch_dtype=compute_dtype, **common
    )


def _require_targets(trainer, pad_token_id: Optional[int]) -> None:  # noqa: ANN001
    """Refuses records that leave a causal model nothing to predict: it predicts every token after
    the first, and the collator masks padding, which is often the end token too. The loss of such
    a record is NaN, and Metal stops on its empty tensor."""
    for kind, dataset in (
        ("training", trainer.train_dataset),
        ("evaluation", trainer.eval_dataset),
    ):
        if dataset is None:
            continue
        empty = sum(
            all(token == pad_token_id for token in row["input_ids"][1:]) for row in dataset
        )
        if empty:
            raise JobError(
                f"{empty} of {len(dataset)} {kind} records leave nothing to predict "
                f"after truncation to {trainer.args.max_seq_length} tokens"
            )


def _run_sft(req: TrainRequest, job_id: str) -> str:
    from trl import SFTConfig, SFTTrainer

    tokenizer = _load_tokenizer(req.base_model)
    model = _load_model(req.base_model, req.method)

    train_texts = [{"text": _format_record(r, tokenizer)} for r in req.train_data]
    train_ds = Dataset.from_list(train_texts)
    eval_ds = None
    if req.eval_data:
        eval_ds = Dataset.from_list(
            [{"text": _format_record(r, tokenizer)} for r in req.eval_data]
        )

    hp = req.hyperparams
    use_bf16 = _supports_bf16()
    sft_config = SFTConfig(
        output_dir=req.output_dir,
        num_train_epochs=hp.epochs,
        per_device_train_batch_size=hp.batch_size,
        gradient_accumulation_steps=hp.grad_accum,
        learning_rate=hp.lr,
        # trl 0.12.1: pole nazywa się max_seq_length (nie max_length).
        max_seq_length=hp.max_seq_len,
        # Dataset ma jawną kolumnę "text" zbudowaną przez _format_record.
        dataset_text_field="text",
        packing=False,
        bf16=use_bf16,
        fp16=(_DEVICE == "cuda" and not use_bf16),
        logging_steps=1,
        # Otherwise the Trainer reports the average of earlier losses in place of a NaN.
        logging_nan_inf_filter=False,
        save_strategy="no",
        report_to=[],
        # tqdm pisze pasek postępu na stderr; gdy supervisor zamknie/zapcha pipe
        # → BrokenPipeError ubija trening. Wyłączamy paski (loss leci przez callback).
        disable_tqdm=True,
        eval_strategy="epoch" if eval_ds is not None else "no",
        eval_on_start=eval_ds is not None,
    )

    peft_config = _peft_config_for(req)

    # trl 0.12.1: SFTTrainer przyjmuje tokenizer= (deprecation, ale działa);
    # processing_class doszedł dopiero w nowszym trl.
    trainer = SFTTrainer(
        model=model,
        args=sft_config,
        train_dataset=train_ds,
        eval_dataset=eval_ds,
        tokenizer=tokenizer,
        peft_config=peft_config,
        callbacks=[ProgressCallback(job_id)],
    )
    _require_targets(trainer, tokenizer.pad_token_id)
    trainer.train()
    return _save_artifact(trainer, tokenizer, req)


def _run_dpo(req: TrainRequest, job_id: str) -> str:
    from trl import DPOConfig, DPOTrainer

    tokenizer = _load_tokenizer(req.base_model)
    model = _load_model(req.base_model, req.method)

    # DPO wymaga par preferencji: {prompt, chosen, rejected}.
    for r in req.train_data:
        if not {"prompt", "chosen", "rejected"} <= set(r):
            raise JobError("DPO records must contain 'prompt', 'chosen', 'rejected'")
    train_ds = Dataset.from_list(
        [
            {"prompt": r["prompt"], "chosen": r["chosen"], "rejected": r["rejected"]}
            for r in req.train_data
        ]
    )
    eval_ds = None
    if req.eval_data:
        eval_ds = Dataset.from_list(
            [
                {"prompt": r["prompt"], "chosen": r["chosen"], "rejected": r["rejected"]}
                for r in req.eval_data
            ]
        )

    hp = req.hyperparams
    use_bf16 = _supports_bf16()
    # max_prompt_length to połowa budżetu sekwencji; reszta na chosen/rejected.
    dpo_config = DPOConfig(
        output_dir=req.output_dir,
        num_train_epochs=hp.epochs,
        per_device_train_batch_size=hp.batch_size,
        gradient_accumulation_steps=hp.grad_accum,
        learning_rate=hp.lr,
        beta=0.1,
        max_length=hp.max_seq_len,
        max_prompt_length=hp.max_seq_len // 2,
        bf16=use_bf16,
        fp16=(_DEVICE == "cuda" and not use_bf16),
        logging_steps=1,
        # Otherwise the Trainer reports the average of earlier losses in place of a NaN.
        logging_nan_inf_filter=False,
        save_strategy="no",
        report_to=[],
        # tqdm pisze pasek postępu na stderr; gdy supervisor zamknie/zapcha pipe
        # → BrokenPipeError ubija trening. Wyłączamy paski (loss leci przez callback).
        disable_tqdm=True,
        eval_strategy="epoch" if eval_ds is not None else "no",
        eval_on_start=eval_ds is not None,
    )

    peft_config = _peft_config_for(req)

    # trl 0.12.1: DPOTrainer przyjmuje tokenizer= (deprecation, ale działa).
    trainer = DPOTrainer(
        model=model,
        args=dpo_config,
        train_dataset=train_ds,
        eval_dataset=eval_ds,
        tokenizer=tokenizer,
        peft_config=peft_config,
        callbacks=[ProgressCallback(job_id)],
    )
    trainer.train()
    return _save_artifact(trainer, tokenizer, req)


def _to_messages(record: dict[str, Any]) -> dict[str, Any]:
    """Mapuje rekord {prompt,response} na format konwersacyjny `messages`
    wymagany przez DataCollatorForChatML (GKD). Brak response → sama tura usera."""
    prompt = record.get("prompt") or record.get("question") or record.get("text") or ""
    response = record.get("response") or record.get("answer") or record.get("completion") or ""
    messages = [{"role": "user", "content": prompt}]
    if response:
        messages.append({"role": "assistant", "content": response})
    return {"messages": messages}


def _run_kd(req: TrainRequest, job_id: str) -> str:
    """Knowledge distillation (GKD) - student uczy się rozkładu nauczyciela.
    Student = base_model (+LoRA/QLoRA); teacher = req.teacher_model (większy)."""
    from trl import GKDConfig, GKDTrainer

    tokenizer = _load_tokenizer(req.base_model)
    model = _load_model(req.base_model, req.method)

    train_ds = Dataset.from_list([_to_messages(r) for r in req.train_data])
    eval_ds = (
        Dataset.from_list([_to_messages(r) for r in req.eval_data])
        if req.eval_data
        else None
    )

    hp = req.hyperparams
    use_bf16 = _supports_bf16()
    gkd_config = GKDConfig(
        output_dir=req.output_dir,
        num_train_epochs=hp.epochs,
        per_device_train_batch_size=hp.batch_size,
        gradient_accumulation_steps=hp.grad_accum,
        learning_rate=hp.lr,
        max_seq_length=hp.max_seq_len,
        # lmbda=on-policy frac, beta=interpolacja JSD, temperatura softmaxu.
        lmbda=0.5,
        beta=0.5,
        temperature=0.9,
        max_new_tokens=hp.max_seq_len // 2,
        bf16=use_bf16,
        fp16=(_DEVICE == "cuda" and not use_bf16),
        logging_steps=1,
        # Otherwise the Trainer reports the average of earlier losses in place of a NaN.
        logging_nan_inf_filter=False,
        save_strategy="no",
        report_to=[],
        disable_tqdm=True,
        eval_strategy="epoch" if eval_ds is not None else "no",
        eval_on_start=eval_ds is not None,
    )

    peft_config = _peft_config_for(req)

    # Teacher ładowany przez trainer z teacher_model_name_or_path (w eval-mode,
    # bez gradientów). Student dostaje peft_config gdy lora/qlora.
    gkd_config.teacher_model_name_or_path = req.teacher_model
    trainer = GKDTrainer(
        model=model,
        teacher_model=req.teacher_model,
        args=gkd_config,
        train_dataset=train_ds,
        eval_dataset=eval_ds,
        processing_class=tokenizer,
        peft_config=peft_config,
        callbacks=[ProgressCallback(job_id)],
    )
    trainer.train()
    return _save_artifact(trainer, tokenizer, req)


def _save_artifact(trainer, tokenizer, req: TrainRequest) -> str:  # noqa: ANN001
    """Zapisuje adapter (LoRA/QLoRA) lub pełny model do output_dir.

    Gdy `merge_adapter=True` i metoda to lora/qlora/dora, łączy wagi adaptera z bazą
    i zapisuje samodzielny model do podkatalogu `merged/`.
    """
    # Pod DDP synchronizujemy rangi przed zapisem, a sam zapis robi tylko ranga 0
    # (trainer.save_model i tak jest rank-aware; merge robimy jawnie na randze 0).
    try:
        trainer.accelerator.wait_for_everyone()
    except Exception:  # noqa: BLE001
        pass
    os.makedirs(req.output_dir, exist_ok=True)
    trainer.save_model(req.output_dir)
    if _RANK == 0:
        tokenizer.save_pretrained(req.output_dir)

    if req.merge_adapter and req.method in ("lora", "qlora", "dora"):
        merged_dir = os.path.join(req.output_dir, "merged")
        if _RANK == 0:
            os.makedirs(merged_dir, exist_ok=True)
            merged = trainer.model.merge_and_unload()
            merged.save_pretrained(merged_dir)
            tokenizer.save_pretrained(merged_dir)
        return merged_dir

    return req.output_dir


def _run_objective(req: TrainRequest, job_id: str) -> str:
    if req.objective == "dpo":
        return _run_dpo(req, job_id)
    if req.objective == "kd":
        return _run_kd(req, job_id)
    if req.objective == "sft":
        return _run_sft(req, job_id)
    raise ValueError(f"unknown objective: {req.objective}")


def _name_origin(req: TrainRequest) -> None:
    """The saved model names the repository and commit it grew from, not a directory of this
    machine. An export reads them back, so an adapter is only ever merged with its own base."""
    for folder in (req.output_dir, os.path.join(req.output_dir, "merged")):
        for name, origin in (
            (
                "adapter_config.json",
                {"base_model_name_or_path": req.base_model, "revision": req.base_revision},
            ),
            ("config.json", {"_name_or_path": req.base_model}),
        ):
            path = os.path.join(folder, name)
            if not os.path.exists(path):
                continue
            with open(path, encoding="utf-8") as fh:
                config = json.load(fh)
            with open(path, "w", encoding="utf-8") as fh:
                json.dump(config | origin, fh, indent=2)


def worker_main(spec_path: str, status_path: str, job_id: str, request_sha256: str) -> int:
    """Wejście PODPROCESU `torchrun` (jedna ranga = jeden GPU). Uruchamiany przez
    `python server.py worker ...`. Trener HF sam robi DDP z env RANK/LOCAL_RANK/
    WORLD_SIZE ustawionych przez torchrun. Status pisze pierwsza ranga węzła."""
    global _STATUS_FILE
    _STATUS_FILE = status_path
    with _JOBS_LOCK:
        _JOBS[job_id] = JobState(job_id=job_id)
    rc = 0
    try:
        with open(spec_path, "rb") as fh:
            raw = fh.read()
        if hashlib.sha256(raw).hexdigest() != request_sha256:
            raise OriginError("training request changed on disk")
        req = TrainRequest.model_validate_json(raw)
        req.output_dir = _sanitize_output_dir(req.output_dir)
        models = {"base_model": _pinned(req.base_model, req.base_revision)}
        loaded = {"base_revision": os.path.basename(models["base_model"])}
        if req.objective == "kd":
            models["teacher_model"] = _pinned(req.teacher_model, req.teacher_revision)
            loaded["teacher_revision"] = os.path.basename(models["teacher_model"])
        _update(job_id, **loaded)
        artifact = _run_objective(req.model_copy(update=models), job_id)
        if _RANK == 0:
            _name_origin(req)
        _update(job_id, status="succeeded", artifact_path=artifact)
    except Exception as exc:  # noqa: BLE001
        _update(job_id, status="failed", error=_failure("training", exc))
        rc = 1
    finally:
        try:
            import gc

            gc.collect()
            if torch.cuda.is_available():
                torch.cuda.empty_cache()
        except Exception:  # noqa: BLE001
            pass
    return rc


def _update_export(export_id: str, **changes: Any) -> None:
    with _EXPORTS_LOCK:
        st = _EXPORTS.get(export_id)
        if st is None:
            return
        for key, value in changes.items():
            setattr(st, key, value)


def _tool_error(tool: str, run: subprocess.CompletedProcess) -> JobError:
    """What the tool said names paths, so it stays in the log. It reads only the merged model,
    never the training data."""
    LOG.error("%s said:\n%s", tool, run.stderr[-1500:])
    return JobError(f"{tool} failed (exit code {run.returncode})")


def _export_worker(req: ExportRequest, export_id: str) -> None:
    # Slot eksportu trzymamy przez całą operację (merge model w RAM) i zwalniamy
    # w finally - niezależnie od wyniku, żeby nie zablokować kolejnych eksportów.
    work: Optional[str] = None
    # Eksport MLX/safetensors: silnik MLX (Apple) ładuje model w formacie HF
    # safetensors WPROST - nie potrzeba konwersji GGUF ani narzędzi llama.cpp.
    # Produkujemy scalony (LoRA→base) model safetensors i zwracamy KATALOG.
    is_safetensors = req.outtype in _SAFETENSORS_OUTTYPES
    try:
        if not is_safetensors:
            if not os.path.isdir(LLAMA_CPP_DIR):
                raise JobError("narzędzia konwersji GGUF niedostępne (LLAMA_CPP_DIR)")
            convert_script = os.path.join(LLAMA_CPP_DIR, "convert_hf_to_gguf.py")
            if not os.path.exists(convert_script):
                raise JobError("narzędzia konwersji GGUF niedostępne (LLAMA_CPP_DIR)")

        with open(
            os.path.join(req.adapter_path, "adapter_config.json"), encoding="utf-8"
        ) as fh:
            trained = json.load(fh)
        if (trained.get("base_model_name_or_path"), trained.get("revision")) != (
            req.base_model,
            req.base_revision,
        ):
            raise OriginError(
                f"adapter was not trained on revision {req.base_revision} of {req.base_model}"
            )
        base_path = _pinned(req.base_model, req.base_revision)

        out_dir = os.path.join(ARTIFACTS_ROOT, "exports", export_id)
        os.makedirs(out_dir, exist_ok=True)

        # MLX/safetensors: scalamy wprost do trwałego katalogu wyjściowego i kończymy.
        if is_safetensors:
            base = AutoModelForCausalLM.from_pretrained(
                base_path, torch_dtype=torch.float16, trust_remote_code=ALLOW_REMOTE_CODE
            )
            from peft import PeftModel

            model = PeftModel.from_pretrained(base, req.adapter_path).merge_and_unload()
            merged_out = os.path.join(out_dir, "mlx-model")
            os.makedirs(merged_out, exist_ok=True)
            model.save_pretrained(merged_out, safe_serialization=True)
            AutoTokenizer.from_pretrained(
                base_path, trust_remote_code=ALLOW_REMOTE_CODE
            ).save_pretrained(merged_out)
            size = sum(
                os.path.getsize(os.path.join(dp, f))
                for dp, _, fs in os.walk(merged_out)
                for f in fs
            )
            _update_export(
                export_id, status="succeeded", gguf_path=merged_out, size_bytes=size
            )
            return

        work = tempfile.mkdtemp(prefix="tf-export-")
        base = AutoModelForCausalLM.from_pretrained(
            base_path, torch_dtype=torch.float16, trust_remote_code=ALLOW_REMOTE_CODE
        )
        from peft import PeftModel

        model = PeftModel.from_pretrained(base, req.adapter_path).merge_and_unload()
        merged_dir = os.path.join(work, "merged")
        model.save_pretrained(merged_dir, safe_serialization=True)
        AutoTokenizer.from_pretrained(
            base_path, trust_remote_code=ALLOW_REMOTE_CODE
        ).save_pretrained(merged_dir)

        env = dict(os.environ, PYTHONPATH=os.path.join(LLAMA_CPP_DIR, "gguf-py"))

        # K-quant (Q4_K_M itd.) konwerter robi w dwóch krokach: najpierw f16
        # GGUF, potem llama-quantize do typu docelowego. f16/q8_0 idą wprost.
        is_kquant = req.outtype in _QUANTIZE_OUTTYPES
        convert_outtype = "f16" if is_kquant else req.outtype
        gguf_path = os.path.join(out_dir, f"model-{req.outtype}.gguf")
        convert_path = (
            os.path.join(out_dir, "model-f16-intermediate.gguf")
            if is_kquant
            else gguf_path
        )

        r = subprocess.run(
            [
                sys.executable,
                convert_script,
                merged_dir,
                "--outfile",
                convert_path,
                "--outtype",
                convert_outtype,
            ],
            env=env,
            capture_output=True,
            text=True,
        )
        if r.returncode != 0 or not os.path.exists(convert_path):
            raise _tool_error("GGUF conversion", r)

        if is_kquant:
            quant_bin = _find_quantize_bin()
            if quant_bin is None:
                raise JobError(
                    "llama-quantize niedostępny - zbuduj go (cmake --target "
                    "llama-quantize) lub ustaw LLAMA_QUANTIZE_BIN; f16/q8_0 nie "
                    "wymagają binarki"
                )
            q = subprocess.run(
                [quant_bin, convert_path, gguf_path, _QUANTIZE_OUTTYPES[req.outtype]],
                capture_output=True,
                text=True,
            )
            # Sprzątamy pośredni f16 niezależnie od wyniku - bywa duży (~1 GB).
            try:
                os.remove(convert_path)
            except OSError:
                pass
            if q.returncode != 0 or not os.path.exists(gguf_path):
                raise _tool_error("llama-quantize", q)

        size = os.path.getsize(gguf_path)
        _update_export(
            export_id, status="succeeded", gguf_path=gguf_path, size_bytes=size
        )
    except Exception as exc:  # noqa: BLE001
        _update_export(export_id, status="failed", error=_failure("export", exc))
    finally:
        if work is not None:
            shutil.rmtree(work, ignore_errors=True)
        _EXPORT_SLOT.release()


@app.get("/health")
def health() -> dict[str, Any]:
    cuda = torch.cuda.is_available()
    return {
        "status": "ok",
        "engine": "ml-training",
        "contract": CONTRACT,
        "cuda": cuda,
        "gpus": torch.cuda.device_count() if cuda else 0,
    }


def _resolve_nproc(req: TrainRequest) -> int:
    """Liczba procesów (GPU) na TYM węźle: z dist.nproc_per_node / num_gpus, ucięta
    do realnie dostępnych kart. Min 1 (CPU/1 GPU)."""
    avail = torch.cuda.device_count() if torch.cuda.is_available() else 0
    avail = max(1, avail)
    want = None
    if req.dist and req.dist.nproc_per_node:
        want = req.dist.nproc_per_node
    elif req.num_gpus:
        want = req.num_gpus
    if want is None:
        return avail
    return max(1, min(want, avail))


def _local_route_to(master_addr: str) -> tuple[Optional[str], Optional[str]]:
    """(local_ip, iface) którym węzeł REALNIE dociera do `master_addr`. Sztuczka:
    UDP connect (bez wysyłki) → IP wyjściowe → dopasowanie do interfejsu. Używane:
    (1) `--local-addr` torchrun, żeby węzeł ogłaszał SWOJE IP, a nie hostname (który
    może rozwiązywać się na zły/publiczny adres przez DNS); (2) NCCL_SOCKET_IFNAME,
    bo host multi-homed bez tego wiesza collective na nieosiągalnej karcie."""
    import socket as _socket

    local_ip: Optional[str] = None
    try:
        s = _socket.socket(_socket.AF_INET, _socket.SOCK_DGRAM)
        try:
            s.connect((master_addr, 9))  # discard port; brak realnej transmisji
            local_ip = s.getsockname()[0]
        finally:
            s.close()
    except Exception:  # noqa: BLE001
        return (None, None)
    iface: Optional[str] = None
    try:
        out = subprocess.run(
            ["ip", "-o", "-4", "addr", "show"],
            capture_output=True, text=True, timeout=5,
        ).stdout
        for line in out.splitlines():
            parts = line.split()
            if len(parts) >= 4 and parts[2] == "inet" and parts[3].split("/")[0] == local_ip:
                iface = parts[1]
                break
    except Exception:  # noqa: BLE001
        iface = None
    return (local_ip, iface)


def _build_torchrun_cmd(req: TrainRequest, worker: list[str], job_id: str, nproc: int) -> list[str]:
    """Buduje komendę torchrun: single-node (--standalone) lub multi-node
    (--nnodes/--node-rank/--rdzv-endpoint c10d) dla treningu rozproszonego.
    Non-CUDA (macOS MPS / CPU): brak GPU/DDP - worker leci BEZPOSREDNIO (single-
    process), bo torch.distributed.run zaklada wielo-GPU i psuje sie na MPS/CPU."""
    if _DEVICE != "cuda":
        return [sys.executable, *worker]
    cmd = [sys.executable, "-m", "torch.distributed.run"]
    d = req.dist
    if d and d.nnodes > 1:
        if not d.master_addr:
            raise JobError("dist.master_addr wymagany dla nnodes>1")
        # rdzv-id MUSI być wspólny między węzłami (run_id), nie lokalny job_id.
        # Walidacja: tylko [A-Za-z0-9._-], max 128 - chroni torchrun/log przed
        # śmieciowym/wstrzykniętym wejściem (rdzv_id bywa z zewnątrz).
        rdzv_id = d.rdzv_id or job_id
        if not re.fullmatch(r"[A-Za-z0-9._-]{1,128}", rdzv_id or ""):
            raise JobError("invalid rdzv_id")
        cmd += [
            "--nnodes", str(d.nnodes),
            "--node-rank", str(d.node_rank),
            "--nproc-per-node", str(nproc),
            "--rdzv-backend", "c10d",
            "--rdzv-endpoint", f"{d.master_addr}:{d.master_port}",
            "--rdzv-id", rdzv_id,
        ]
        # --local-addr: węzeł ogłasza SWOJE IP (nie hostname). Bez tego c10d store
        # rozgłasza hostname (np. "hazai"), który u peera potrafi rozwiązać się na
        # zły/publiczny adres przez DNS → connect fail. local_ip = IP, którym TEN
        # węzeł dociera do mastera (dla rank-0 to jego własny master_addr).
        local_ip, _ = _local_route_to(d.master_addr)
        if local_ip:
            cmd += ["--local-addr", local_ip]
    else:
        cmd += ["--standalone", "--nnodes", "1", "--nproc-per-node", str(nproc)]
    return cmd + worker


def _apply_snapshot(st: "JobState", snap: dict[str, Any]) -> None:
    for key in (
        "status", "step", "total_steps", "train_loss", "eval_loss", "base_eval_loss", "error",
        "artifact_path",
        "base_revision", "teacher_revision",
    ):
        if key in snap and snap[key] is not None:
            setattr(st, key, snap[key])


def _tail(path: str, n: int) -> str:
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as fh:
            return fh.read()[-n:]
    except Exception:  # noqa: BLE001
        return ""


def _reap_train(job_id: str) -> None:
    """Czeka na proces torchrun, finalizuje status i ZWALNIA slot (zawsze)."""
    info = _PROCS.get(job_id)
    if not info:
        return
    proc = info["proc"]
    rc = proc.wait()
    try:
        snap = json.loads(_tail(info["status_path"], 100_000) or "{}")
    except Exception:  # noqa: BLE001
        snap = {}
    with _JOBS_LOCK:
        st = _JOBS.get(job_id)
        if st is not None:
            if snap:
                _apply_snapshot(st, snap)
            if st.cancel_requested:
                # Proces ubity na żądanie - jego rc/log nie opisuje awarii.
                st.status = "cancelled"
                st.error = None
            elif st.status == "running":
                # Proces padł nie zostawiając terminalnego statusu. Jego wyjście nazywa
                # ścieżki tej maszyny, więc klient dostaje tylko kod.
                st.status = "failed"
                st.error = f"training process ended without a result (exit code {rc})"
                LOG.error("job %s: %s, see %s", job_id, st.error, info["log_path"])
        if not info.get("released"):
            _TRAIN_SLOT.release()
            info["released"] = True


async def _body(request: Request) -> bytes:
    return await request.body()


@app.post("/train")
def train(raw: bytes = Depends(_body)) -> dict[str, Any]:
    # The digest covers the body as it came, so the sender can compare it with what it sent: the
    # data, both models with their commits and the parameters in one.
    request_sha256 = hashlib.sha256(raw).hexdigest()
    try:
        req = TrainRequest.model_validate_json(raw)
    except ValidationError as exc:
        # Only the names: the values may be training data.
        fields = sorted({".".join(map(str, e["loc"][:2])) or "body" for e in exc.errors()})
        raise HTTPException(422, f"invalid request: {', '.join(fields)}") from None
    if req.method not in ("lora", "qlora", "dora", "full"):
        raise HTTPException(400, "invalid method (allowed: lora, qlora, dora, full)")
    if req.objective not in ("sft", "dpo", "kd"):
        raise HTTPException(400, "invalid objective (allowed: sft, dpo, kd)")
    if req.objective == "kd" and not (req.teacher_model and req.teacher_revision):
        raise HTTPException(400, "objective 'kd' requires 'teacher_model' and 'teacher_revision'")

    # Walidacja wejścia PRZED zajęciem slotu/utworzeniem joba - błędne żądanie
    # nie może uruchomić treningu ani zablokować kolejki.
    try:
        req.output_dir = _sanitize_output_dir(req.output_dir)
    except ValueError as exc:
        raise HTTPException(400, str(exc)) from exc

    job_id = req.job_id or uuid.uuid4().hex

    # Jeden trening naraz: gdy slot zajęty, odmawiamy 429 bez tworzenia joba.
    if not _TRAIN_SLOT.acquire(blocking=False):
        raise HTTPException(429, "another training job is already running")

    try:
        with _JOBS_LOCK:
            if job_id in _JOBS and _JOBS[job_id].status == "running":
                raise HTTPException(409, "this job is already running")

        os.makedirs(req.output_dir, exist_ok=True)
        spec_path = os.path.join(req.output_dir, ".train_spec.json")
        status_path = os.path.join(req.output_dir, ".train_status.json")
        log_path = os.path.join(req.output_dir, ".train.log")
        with open(spec_path, "wb") as fh:
            fh.write(raw)
        nproc = _resolve_nproc(req)
        nnodes = req.dist.nnodes if req.dist else 1
        world = nproc * nnodes
        # Wstępny status na dysku, żeby /status działał zanim ranga 0 cokolwiek napisze.
        with open(status_path, "w", encoding="utf-8") as fh:
            json.dump({"job_id": job_id, "status": "running", "step": 0, "total_steps": 0}, fh)
        worker = [
            os.path.abspath(__file__),
            "worker",
            "--spec", spec_path,
            "--status", status_path,
            "--job", job_id,
            "--sha256", request_sha256,
        ]
        cmd = _build_torchrun_cmd(req, worker, job_id, nproc)
        env = dict(os.environ)
        env["TOKENIZERS_PARALLELISM"] = "false"
        # Multi-node: przypnij NCCL/Gloo do interfejsu, którym REALNIE dosięgamy
        # mastera. Bez tego host multi-homed (kilka podsieci) wiesza rendezvous/
        # collective na nieosiągalnej karcie. Nie nadpisujemy, gdy user ustawił ręcznie.
        if req.dist and req.dist.nnodes > 1 and req.dist.master_addr:
            _lip, iface = _local_route_to(req.dist.master_addr)
            if iface:
                env.setdefault("NCCL_SOCKET_IFNAME", iface)
                env.setdefault("GLOO_SOCKET_IFNAME", iface)
            # Cross-machine po zwykłym ethernecie: NCCL musi iść SOCKETAMI, nie
            # InfiniBand/P2P/shared-mem (te nie istnieją między osobnymi hostami i
            # powodują twardy crash/hang w init NCCL). Wymuszamy transport socketowy.
            env.setdefault("NCCL_IB_DISABLE", "1")
            env.setdefault("NCCL_P2P_DISABLE", "1")
            env.setdefault("NCCL_SHM_DISABLE", "1")
            env.setdefault("NCCL_DEBUG", "WARN")
        log_fh = open(log_path, "w", encoding="utf-8")  # noqa: SIM115
        proc = subprocess.Popen(cmd, stdout=log_fh, stderr=subprocess.STDOUT, env=env)
        with _JOBS_LOCK:
            _JOBS[job_id] = JobState(job_id=job_id, request_sha256=request_sha256)
            _PROCS[job_id] = {
                "proc": proc,
                "status_path": status_path,
                "log_path": log_path,
                "released": False,
                "world_size": world,
            }
        threading.Thread(target=_reap_train, args=(job_id,), name=f"reap-{job_id}", daemon=True).start()
    except HTTPException:
        _TRAIN_SLOT.release()
        raise
    except BaseException as exc:
        _TRAIN_SLOT.release()
        raise HTTPException(500, _failure("training launch", exc)) from exc

    return {
        "job_id": job_id,
        "status": "running",
        "world_size": world,
        "request_sha256": request_sha256,
    }


@app.get("/status/{job_id}")
def status(job_id: str) -> dict[str, Any]:
    with _JOBS_LOCK:
        st = _JOBS.get(job_id)
        info = _PROCS.get(job_id)
        if st is None:
            raise HTTPException(404, "unknown job")
        # Status pisze ranga tego węzła do pliku - wczytaj najświeższy snapshot. Po statusie
        # terminalnym (ustawia go reaper) plik nie ma już nic do powiedzenia i nie
        # może cofnąć joba do `running`.
        if info and st.status == "running":
            try:
                snap = json.loads(_tail(info["status_path"], 100_000) or "{}")
                if snap:
                    _apply_snapshot(st, snap)
            except Exception:  # noqa: BLE001
                pass
        out = st.snapshot()
        if info:
            out["world_size"] = info.get("world_size", 1)
        return out


@app.post("/cancel/{job_id}")
def cancel(job_id: str) -> dict[str, Any]:
    """Ubija proces torchrun treningu. To jedyny pewny sposób zwolnienia GPU -
    trening biegnie w osobnym procesie (ew. wielu rangach), więc kooperacyjna flaga
    w serwerze nic by nie dała. `SIGTERM`, a po `_CANCEL_GRACE_S` `SIGKILL`; reaper
    zamyka job jako `cancelled`. Job już zakończony wraca z `cancelled: false`."""
    with _JOBS_LOCK:
        st = _JOBS.get(job_id)
        info = _PROCS.get(job_id)
        if st is None:
            raise HTTPException(404, "unknown job")
        if st.status != "running":
            return {"job_id": job_id, "status": st.status, "cancelled": False}
        st.cancel_requested = True
        proc = info.get("proc") if info else None

    if proc is not None and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=_CANCEL_GRACE_S)
        except subprocess.TimeoutExpired:
            proc.kill()
    return {"job_id": job_id, "status": "running", "cancelled": True}


@app.get("/models/{job_id}/path")
def model_path(job_id: str) -> dict[str, Any]:
    with _JOBS_LOCK:
        st = _JOBS.get(job_id)
        if st is None:
            raise HTTPException(404, "unknown job")
        if st.status != "succeeded" or not st.artifact_path:
            raise HTTPException(409, f"the job has no artifact (status={st.status})")
        return {"job_id": job_id, "artifact_path": st.artifact_path}


@app.post("/export")
def export(req: ExportRequest) -> dict[str, Any]:
    if req.outtype not in _ALLOWED_OUTTYPES:
        raise HTTPException(400, f"invalid outtype (allowed: {', '.join(_ALLOWED_OUTTYPES)})")
    if not req.adapter_path or not os.path.isdir(req.adapter_path):
        raise HTTPException(400, "adapter_path is not a directory")
    if not os.path.exists(os.path.join(req.adapter_path, "adapter_config.json")):
        raise HTTPException(400, "adapter_path has no adapter_config.json")

    export_id = req.export_id or uuid.uuid4().hex

    # Jeden eksport naraz: gdy slot zajęty, odmawiamy 429 bez tworzenia stanu.
    if not _EXPORT_SLOT.acquire(blocking=False):
        raise HTTPException(429, "another export is already running")

    try:
        with _EXPORTS_LOCK:
            if export_id in _EXPORTS and _EXPORTS[export_id].status == "running":
                raise HTTPException(409, "this export is already running")
            _EXPORTS[export_id] = ExportState(export_id=export_id)

        thread = threading.Thread(
            target=_export_worker,
            args=(req, export_id),
            name=f"export-{export_id}",
            daemon=True,
        )
        thread.start()
    except BaseException:
        # Worker, który zwolniłby slot, nigdy nie ruszył - slot musi wrócić.
        _EXPORT_SLOT.release()
        raise

    return {"export_id": export_id}


@app.get("/export_status/{export_id}")
def export_status(export_id: str) -> dict[str, Any]:
    with _EXPORTS_LOCK:
        st = _EXPORTS.get(export_id)
        if st is None:
            raise HTTPException(404, "unknown export")
        return st.snapshot()


# Wejście PODPROCESU treningu (torchrun uruchamia `python server.py worker ...`).
# Serwer FastAPI startuje przez `uvicorn server:app`, więc ten blok go nie dotyczy.
if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description="ml-training worker (torchrun child)")
    parser.add_argument("mode", choices=["worker"])
    parser.add_argument("--spec", required=True)
    parser.add_argument("--status", required=True)
    parser.add_argument("--job", required=True)
    parser.add_argument("--sha256", required=True)
    _args = parser.parse_args()
    sys.exit(worker_main(_args.spec, _args.status, _args.job, _args.sha256))
