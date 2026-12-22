# =============================================================================
# Plik: server.py
# Opis: Realny tabularny serwer treningowy AutoGluon. FastAPI wystawia
#       /train_tabular, /status/{job_id}, /admit/{job_id}/{number},
#       /cancel/{job_id} i /health. Trening (TabularPredictor) biegnie w tle na
#       osobnym wątku; każdy kandydat czeka przed uczeniem na zgodę Core, a wyniki
#       (best model, leaderboard z metrykami na holdoucie) trafiają do
#       współdzielonego słownika statusów w pamięci. CUDA (NVIDIA) gdy dostępna,
#       inaczej CPU. Klasyfikacja + regresja.
# Przykład: POST /train_tabular {"dataset_b64":"<base64 csv>","filename":"d.csv",
#           "dataset_sha256":"<sha256 of the decoded bytes>",
#           "target_column":"label","task":"classification","time_limit_secs":120}
# =============================================================================

from __future__ import annotations

import ast
import base64
import binascii
import hashlib
import inspect
import logging
import shutil
import sys
import tempfile
import threading
import traceback
import uuid
import warnings
from dataclasses import asdict, dataclass, field
from importlib.util import find_spec
from io import BytesIO
from typing import Any, Optional

import pandas as pd
from fastapi import FastAPI, HTTPException
from pydantic import BaseModel, Field
from sklearn.metrics import (
    accuracy_score,
    f1_score,
    mean_squared_error,
    r2_score,
)
from sklearn.model_selection import train_test_split

import autogluon
from importlib.metadata import (
    PackageNotFoundError,
    packages_distributions,
    version as _pkg_version,
)


def _autogluon_version() -> str:
    # AutoGluon to namespace package - nie ma `autogluon.__version__`;
    # wersję czytamy z metadanych zainstalowanego `autogluon.tabular`.
    try:
        return _pkg_version("autogluon.tabular")
    except PackageNotFoundError:
        return "unknown"
from autogluon.core.callbacks import AbstractCallback
from autogluon.core.models import AbstractModel
from autogluon.tabular import TabularPredictor

app = FastAPI(title="TentaFlow AutoGluon Training", version="1.0.0")

# The logger uvicorn sets up for the server, so these lines stand beside its own. They hold
# numbers, fixed words and error types only: names and values from the data never enter the log.
LOG = logging.getLogger("uvicorn.error")


class _WithoutText(logging.Formatter):
    """Where AutoGluon wrote a record, its level and, for an error, its type and the places it
    passed through. The text names columns and classes, and an error may quote their values."""

    def format(self, record: logging.LogRecord) -> str:
        line = f"AutoGluon {record.levelname} at {record.name}:{record.lineno}"
        kind, _, places = record.exc_info or (None, None, None)
        if kind is None:
            return line
        return f"{line}: {kind.__name__}\n{''.join(traceback.format_tb(places))}".rstrip()


def _warned(message, category, filename, lineno, file=None, line=None) -> None:
    """The type and the place of a warning. Its text may quote the cells pandas has read."""
    LOG.warning("%s at %s:%d", category.__name__, filename, lineno)


# Both hold for the whole process: `warnings.catch_warnings` is not safe between threads, so
# the end of one job could bring the text back for the next.
_AUTOGLUON_OUTPUT = logging.StreamHandler()
_AUTOGLUON_OUTPUT.setFormatter(_WithoutText())
logging.getLogger("autogluon").handlers = [_AUTOGLUON_OUTPUT]
warnings.showwarning = _warned

# Stały seed dla powtarzalności splitu holdout - ten sam zbiór testowy między
# uruchomieniami, żeby metryki leaderboardu dało się porównywać.
RANDOM_STATE = 42

# What Core may rely on (`CONTRACT` in ml_studio/train_autogluon.rs): from 3 on, a job starts
# only when the bytes match `dataset_sha256`, its status repeats that digest and the engine
# version, and every candidate is announced there and learns only once Core admits it. Core
# sends no data to a service with another number, so raise it in both places together.
CONTRACT = 3

# Read once: a package replaced on disk does not change what this process has loaded.
ENGINE_VERSION = _autogluon_version()
LIBRARIES = {
    module: ", ".join(sorted({f"{name} {_pkg_version(name)}" for name in names}))
    for module, names in packages_distributions().items()
}

# How long a candidate waits for Core. Longer than Core keeps asking after it lost the
# connection, and no longer: the wait is taken off AutoGluon's time and holds the only slot.
CONSENT_WAIT_SECS = 60

# How long a question about a job waits for news. Shorter than Core waits for an answer.
NEWS_WAIT_SECS = 20

# Domyślny budżet czasowy treningu (sekundy), gdy klient nie poda time_limit.
DEFAULT_TIME_LIMIT_SECS = 120


def _detect_num_gpus() -> int:
    """Wykrywa liczbę widocznych GPU CUDA (NVIDIA) przez torch.

    torch jest tu zależnością tranzytywną AutoGluon; w wariancie CPU (bez kół
    CUDA) `torch.cuda.device_count()` zwraca 0. Każdy błąd importu/inicjalizacji
    CUDA traktujemy jako 0 GPU - fallback na CPU musi być bezwzględny.
    """
    try:
        import torch

        return int(torch.cuda.device_count())
    except Exception:  # noqa: BLE001
        return 0


# Wykrywamy GPU raz na starcie procesu - liczba urządzeń nie zmienia się w trakcie
# życia serwera. AutoGluon GPU to w praktyce wyłącznie NVIDIA/CUDA.
NUM_GPUS = _detect_num_gpus()

# Stan jobów żyje w pamięci procesu - job to byt runtime, nie trwały artefakt.
_JOBS: dict[str, "JobState"] = {}
# Guards the jobs and wakes whoever waits for one of them to change.
_CHANGED = threading.Condition()

# Jeden trening naraz na proces. AutoGluon wysyca CPU/RAM już przy jednym modelu -
# równoległe joby konkurowałyby o zasoby i wydłużały oba.
_TRAIN_SLOT = threading.Semaphore(1)


class JobError(Exception):
    """A failure whose text is written here, so it holds nothing of the data."""


@dataclass
class Candidate:
    """One model AutoGluon is about to train. Its number is its place in the job's list."""

    model: str
    algorithm: str
    # waiting | training | completed | failed | skipped (it never learned)
    state: str = "waiting"
    # The class of the error. Its message may quote the data and stays in this process.
    reason: Optional[str] = None


@dataclass
class JobState:
    job_id: str
    dataset_sha256: str
    status: str = "running"  # running | succeeded | failed | stopped
    error: Optional[str] = None
    result: Optional[dict[str, Any]] = None
    candidates: list[Candidate] = field(default_factory=list)
    # No further candidate may learn.
    stop: bool = False
    # Grows with every change, so that a reader can wait for the next one.
    revision: int = 1

    def snapshot(self) -> dict[str, Any]:
        return {
            "job_id": self.job_id,
            "revision": self.revision,
            "dataset_sha256": self.dataset_sha256,
            "engine_version": ENGINE_VERSION,
            "status": self.status,
            "candidates": [asdict(candidate) for candidate in self.candidates],
            "error": self.error,
            "result": self.result,
        }

    def changed(self) -> None:
        """Called with `_CHANGED` held."""
        self.revision += 1
        _CHANGED.notify_all()


class TrainTabularRequest(BaseModel):
    dataset_b64: str = Field(min_length=1)
    dataset_sha256: str = Field(pattern=r"^[0-9a-f]{64}$")
    filename: str = Field(min_length=1)
    target_column: str = Field(min_length=1)
    task: str  # classification | regression
    time_limit_secs: int = Field(default=DEFAULT_TIME_LIMIT_SECS, ge=1, le=86400)


def _end(job: JobState, status: str, **outcome: Any) -> None:
    with _CHANGED:
        for candidate in job.candidates:
            # An error that left the training ended the model that was learning.
            if candidate.state == "training":
                candidate.state = "failed"
        job.status = "stopped" if job.stop else status
        for key, value in outcome.items():
            setattr(job, key, value)
        job.changed()
    LOG.info("job %s: %s%s", job.job_id, job.status, f" ({job.error})" if job.error else "")


def _log_candidate(job: JobState, candidate: Candidate) -> None:
    """The number is the one in the status, which names the model and its algorithm."""
    LOG.log(
        logging.WARNING if candidate.state == "failed" else logging.INFO,
        "job %s: candidate %d %s%s",
        job.job_id,
        job.candidates.index(candidate),
        candidate.state,
        f" ({candidate.reason})" if candidate.reason else "",
    )


def _algorithm(learner: type) -> str:
    """The class that learns, with the libraries its own AutoGluon code names, as installed.

    AutoGluon loads them only inside the fit, which is too late to record them, so they are
    read from the source of the class and of its parents up to the base all models share. A
    missing one is named too: it is why a candidate fails or falls back to another library.
    """
    named: set[str] = set()
    for parent in learner.__mro__:
        if parent is AbstractModel:
            break
        source = inspect.getsource(sys.modules[parent.__module__])
        for node in ast.walk(ast.parse(source)):
            if isinstance(node, ast.Import):
                named.update(alias.name.split(".")[0] for alias in node.names)
            elif isinstance(node, ast.ImportFrom) and node.level == 0:
                named.add(node.module.split(".")[0])
    named -= {*sys.stdlib_module_names, "autogluon"}
    libraries = [LIBRARIES.get(name, f"{name} not installed") for name in sorted(named)]
    return ", ".join([learner.__name__, *dict.fromkeys(libraries)])


class Admission(AbstractCallback):
    """Lets a model learn only once Core has recorded it, and reports how it ended.

    AutoGluon stores its trainer with the callbacks after every model, so this one holds
    nothing but the id of the job.
    """

    def __init__(self, job_id: str) -> None:
        super().__init__()
        self.job_id = job_id

    def _before_model_fit(self, trainer, model, **kwargs) -> tuple[bool, bool]:
        candidate = Candidate(model=model.name, algorithm=_algorithm(type(model)))
        with _CHANGED:
            job = _JOBS[self.job_id]
            if not job.stop:
                job.candidates.append(candidate)
                job.changed()
                _CHANGED.wait_for(
                    lambda: job.stop or candidate.state != "waiting", CONSENT_WAIT_SECS
                )
            admitted = candidate.state == "training" and not job.stop
            if not admitted:
                candidate.state = "skipped"
                job.stop = True
                job.changed()
        # A candidate that came after the stop was never announced.
        if candidate in job.candidates:
            _log_candidate(job, candidate)
        return not admitted, False

    def _after_model_fit(self, trainer, model_names, **kwargs) -> bool:
        job = _JOBS[self.job_id]
        candidate = job.candidates[-1]
        reason = _failures(trainer).get(candidate.model)
        with _CHANGED:
            if candidate.model in trainer.get_model_names():
                candidate.state = "completed"
            elif reason or model_names:
                candidate.state = "failed"
                candidate.reason = reason
            else:
                # AutoGluon had too little time left to begin with it.
                candidate.state = "skipped"
            job.changed()
        _log_candidate(job, candidate)
        return job.stop


def _failures(source: Any) -> dict[str, str]:
    """The class of the error of each failed model. AutoGluon keeps the message and the
    traceback beside it, and both may quote the data."""
    failures = source.model_failures()
    if failures.empty:
        return {}
    return dict(zip(failures["model"], failures["exc_type"]))


def _received_bytes(req: TrainTabularRequest) -> bytes:
    """The bytes to train on, which must be the ones the caller recorded."""
    try:
        raw = base64.b64decode(req.dataset_b64, validate=True)
    except (binascii.Error, ValueError) as exc:
        raise HTTPException(400, f"dataset_b64 is not valid base64: {exc}") from exc
    if not raw:
        raise HTTPException(400, "dataset_b64 decoded to empty bytes")
    if hashlib.sha256(raw).hexdigest() != req.dataset_sha256:
        raise HTTPException(400, "dataset_sha256 does not match the received data")
    return raw


def _read_frame(raw: bytes, filename: str) -> pd.DataFrame:
    """Wczytuje DataFrame.

    XLSX (rozszerzenie .xlsx) idzie przez read_excel, reszta jako CSV. Czytamy
    z BytesIO, żeby nie dotykać dysku przy parsowaniu danych wejściowych.
    """
    buf = BytesIO(raw)
    if filename.lower().endswith(".xlsx"):
        return pd.read_excel(buf)
    return pd.read_csv(buf)


def _build_result(
    predictor: TabularPredictor,
    holdout_df: pd.DataFrame,
    target_column: str,
    task: str,
    train_rows: int,
    is_classification: bool,
) -> dict[str, Any]:
    """Liczy metryki NA HOLDOUCIE dla każdego modelu z leaderboardu.

    Metryki bierzemy z własnych predykcji per-model (predictor.predict z
    model=<name>), nie z wewnętrznego score AutoGluon - dzięki temu kontrakt
    metryk (accuracy/f1_macro vs rmse/r2) jest jednoznaczny i porównywalny.
    """
    y_true = holdout_df[target_column]
    features = holdout_df.drop(columns=[target_column])

    leaderboard_df = predictor.leaderboard(holdout_df, silent=True)
    # fit_time per model - czas trenowania danego modelu (gdy AutoGluon go poda).
    fit_times: dict[str, float] = {}
    if "fit_time" in leaderboard_df.columns:
        for _, row in leaderboard_df.iterrows():
            ft = row.get("fit_time")
            fit_times[str(row["model"])] = (
                float(ft) if ft is not None and pd.notna(ft) else 0.0
            )

    rows: list[dict[str, Any]] = []
    for model_name in leaderboard_df["model"].tolist():
        name = str(model_name)
        entry: dict[str, Any] = {
            "model_name": name,
            "framework": "AutoGluon",
            "accuracy": None,
            "f1_macro": None,
            "rmse": None,
            "r2": None,
            "train_secs": fit_times.get(name, 0.0),
        }
        try:
            preds = predictor.predict(features, model=name)
            if is_classification:
                entry["accuracy"] = float(accuracy_score(y_true, preds))
                entry["f1_macro"] = float(
                    f1_score(y_true, preds, average="macro")
                )
            else:
                entry["rmse"] = float(mean_squared_error(y_true, preds) ** 0.5)
                entry["r2"] = float(r2_score(y_true, preds))
        except Exception as exc:  # noqa: BLE001
            # Pojedynczy model może nie dać się ewaluować (np. wymaga GPU); nie
            # wywalamy całego leaderboardu - zostawiamy metryki jako null.
            LOG.warning("leaderboard row %d has no metrics: %s", len(rows), type(exc).__name__)
        rows.append(entry)

    class_labels: list[str] = []
    if is_classification and predictor.class_labels is not None:
        class_labels = [str(c) for c in predictor.class_labels]

    return {
        "task": task,
        "target_column": target_column,
        "train_rows": int(train_rows),
        "holdout_rows": int(len(holdout_df)),
        "class_labels": class_labels,
        "best_model_name": str(predictor.model_best),
        "leaderboard": rows,
    }


def _train_worker(req: TrainTabularRequest, raw: bytes, job: JobState) -> None:
    model_dir: Optional[str] = None
    try:
        df = _read_frame(raw, req.filename)
        if req.target_column not in df.columns:
            raise JobError("the target column is not in the dataset")
        df = df.dropna(subset=[req.target_column])
        if len(df) < 4:
            raise JobError("dataset has too few labeled rows to train (need >= 4)")

        is_classification = req.task == "classification"
        # Stratyfikacja po targecie tylko gdy każda klasa ma >= 2 próbki, inaczej
        # train_test_split rzuca wyjątek; przy zbyt rzadkich klasach dzielimy bez.
        stratify = None
        if is_classification:
            counts = df[req.target_column].value_counts()
            # ML Studio words this refusal and the next one by their text, as it does for the
            # local engine, which says the same.
            if len(counts) < 2:
                raise JobError("target has fewer than 2 classes - nothing to classify")
            if counts.min() >= 2:
                stratify = df[req.target_column]

        train_df, holdout_df = train_test_split(
            df,
            test_size=0.25,
            random_state=RANDOM_STATE,
            stratify=stratify,
        )
        # A value too rare to stratify by may be in the holdout alone.
        if is_classification and train_df[req.target_column].nunique() < 2:
            raise JobError("training rows hold fewer than 2 classes after the split")

        if is_classification:
            n_classes = df[req.target_column].nunique()
            problem_type = "binary" if n_classes == 2 else "multiclass"
        else:
            problem_type = "regression"

        model_dir = tempfile.mkdtemp(prefix=f"ag-{job.job_id}-")

        predictor = TabularPredictor(
            label=req.target_column,
            problem_type=problem_type,
            path=model_dir,
            # Warnings and errors only. What is left of them is up to `_WithoutText`.
            verbosity=1,
        )
        # medium_quality = szybki preset (mniej modeli/baggingu) - trening mieści
        # się w time_limit i nadaje do interaktywnego „silnika best".
        fit_kwargs: dict[str, Any] = {
            "time_limit": req.time_limit_secs,
            "presets": "medium_quality",
            "callbacks": [Admission(job.job_id)],
            # Models trained side by side do not reach the callbacks.
            "fit_strategy": "sequential",
        }
        # num_gpus przekazujemy TYLKO gdy są GPU. Przy 0 nie podajemy klucza -
        # AutoGluon liczy na CPU (fallback gdy brak CUDA). Przy >0 AutoGluon sam
        # rozdystrybuuje GPU na modele wspierające akcelerację (GBM-y).
        if NUM_GPUS > 0:
            fit_kwargs["num_gpus"] = NUM_GPUS
        # AutoGluon plans this model without looking for its library, so it could only fail.
        if find_spec("fastai") is None:
            fit_kwargs["excluded_model_types"] = ["FASTAI"]
            LOG.info("job %s: FASTAI is not planned, fastai is not installed", job.job_id)
        LOG.info(
            "job %s: training on %d rows, %d held out",
            job.job_id,
            len(train_df),
            len(holdout_df),
        )
        predictor.fit(train_df, **fit_kwargs)
        if job.stop:
            raise JobError("the training was stopped before it finished")
        # AutoGluon calls the callbacks an experimental feature: a model that got past them
        # learned without being recorded.
        announced = {candidate.model for candidate in job.candidates}
        if not announced.issuperset([*predictor.model_names(), *_failures(predictor)]):
            raise JobError("AutoGluon trained a model it had not announced")

        result = _build_result(
            predictor=predictor,
            holdout_df=holdout_df,
            target_column=req.target_column,
            task=req.task,
            train_rows=len(train_df),
            is_classification=is_classification,
        )
        _end(job, "succeeded", result=result)
    except JobError as exc:
        _end(job, "failed", error=str(exc))
    except Exception as exc:  # noqa: BLE001
        # The places without the message, which may quote the data.
        traceback.print_tb(exc.__traceback__)
        _end(job, "failed", error=type(exc).__name__)
    finally:
        # Artefakty modelu są niepotrzebne po policzeniu metryk - sprzątamy katalog
        # tymczasowy, żeby nie zaśmiecać dysku kolejnymi treningami.
        if model_dir:
            shutil.rmtree(model_dir, ignore_errors=True)
        _TRAIN_SLOT.release()


@app.get("/health")
def health() -> dict[str, Any]:
    return {
        "status": "ok",
        "engine": "autogluon",
        "version": ENGINE_VERSION,
        "contract": CONTRACT,
        "num_gpus": NUM_GPUS,
        "device": "cuda" if NUM_GPUS > 0 else "cpu",
    }


@app.post("/train_tabular")
def train_tabular(req: TrainTabularRequest) -> dict[str, Any]:
    if req.task not in ("classification", "regression"):
        raise HTTPException(400, f"invalid task: {req.task}")
    raw = _received_bytes(req)

    # Jeden trening naraz: gdy slot zajęty, odmawiamy 429 bez tworzenia joba.
    if not _TRAIN_SLOT.acquire(blocking=False):
        raise HTTPException(429, "another training job is already running")

    job = JobState(job_id=uuid.uuid4().hex, dataset_sha256=req.dataset_sha256)
    try:
        with _CHANGED:
            _JOBS[job.job_id] = job
        thread = threading.Thread(
            target=_train_worker,
            args=(req, raw, job),
            name=f"ag-train-{job.job_id}",
            daemon=True,
        )
        thread.start()
    except BaseException:
        # Worker, który zwolniłby slot, nigdy nie ruszył - slot musi wrócić sam.
        _TRAIN_SLOT.release()
        raise

    return {"job_id": job.job_id}


def _job(job_id: str) -> JobState:
    job = _JOBS.get(job_id)
    if job is None:
        raise HTTPException(404, f"unknown job: {job_id}")
    return job


@app.get("/status/{job_id}")
def status(job_id: str, seen: int = 0) -> dict[str, Any]:
    """Answers once the job has changed since revision `seen`, or after `NEWS_WAIT_SECS`."""
    with _CHANGED:
        job = _job(job_id)
        _CHANGED.wait_for(lambda: job.revision > seen, NEWS_WAIT_SECS)
        return job.snapshot()


@app.post("/admit/{job_id}/{number}")
def admit(job_id: str, number: int) -> dict[str, Any]:
    """Core has recorded the candidate, so it may learn. Repeating it changes nothing."""
    with _CHANGED:
        job = _job(job_id)
        if not 0 <= number < len(job.candidates):
            raise HTTPException(404, f"unknown candidate: {number}")
        candidate = job.candidates[number]
        if candidate.state == "waiting":
            candidate.state = "training"
            job.changed()
        return {"state": candidate.state}


@app.post("/cancel/{job_id}")
def cancel(job_id: str) -> dict[str, Any]:
    """Nothing more is trained. A model that is already learning ends first."""
    with _CHANGED:
        job = _job(job_id)
        if job.status == "running" and not job.stop:
            job.stop = True
            for candidate in job.candidates:
                if candidate.state == "waiting":
                    candidate.state = "skipped"
            job.changed()
        return {"status": job.status}
