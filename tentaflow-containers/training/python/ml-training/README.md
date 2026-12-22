# ML Training (HF) - native bundle

Serwer treningowy LLM oparty o Hugging Face (`transformers` + `peft` + `trl`).
Realne fine-tuning: SFT, LoRA, QLoRA oraz DPO. Model bazowy i dane podajesz per
job przez REST API - nic nie jest wybierane przy deployu.

`server.py` w tym katalogu i w `training/docker/ml-training/` to ten sam plik.
Obraz Docker nie sięga poza swój katalog, więc ma własną kopię. Po zmianie jednej
skopiuj ją do drugiego katalogu: test w `ml_studio/train_llm.rs` porównuje obie.

## Wersja modelu

Usługa trenuje i scala wyłącznie modele z Hugging Face, w podanym commicie.

- `base_revision` (przy `/train` i `/export`) oraz `teacher_revision` (przy
  `objective: "kd"`) to pełny commit: 40 znaków, małe litery. Gałąź, tag i ścieżka
  na dysku są odrzucane.
- Przed załadowaniem usługa porównuje każdy plik modelu z identyfikatorem, który
  ma w tym commicie. Niezgodny lub niedostępny plik kończy zadanie błędem.
- Odrzucane jest repozytorium z samym adapterem, bo wskazuje inny model bazowy
  bez wersji, a przy `ALLOW_REMOTE_CODE=1` także model z kodem z innego repozytorium.
- Eksport przyjmuje tylko adapter, który ma zapisany ten sam model i commit.
  Adaptery z wcześniejszych wersji usługi nie mają tego zapisu.

## Wymagania

- GPU NVIDIA + sterownik CUDA 12.1 (QLoRA wymaga `bitsandbytes`).
- [`uv`](https://docs.astral.sh/uv/) - sam zainstaluje izolowany Python 3.12,
  nawet gdy host ma 3.14 bez kół `torch`.

## Uruchomienie

```bash
./run.sh                 # nasłuch na 0.0.0.0:8200
PORT=8300 ./run.sh       # inny port
```

`uv` rozwiąże zależności z `pyproject.toml`; `torch` ciągnie z indeksu CUDA 12.1
(`https://download.pytorch.org/whl/cu121`), resztę z PyPI.

## API

- `GET /health` → `{status, engine, contract, cuda, gpus}`. `contract` to numer
  umowy z TentaFlow, obecnie 2. Przy innym TentaFlow nie wysyła danych.
- `POST /train` → start treningu w tle, zwraca `{job_id, status, request_sha256}`.
  `request_sha256` to skrót otrzymanego żądania.
- `GET /status/{job_id}` → `{status, step, total_steps, train_loss, eval_loss, error,
  artifact_path, request_sha256, base_revision, teacher_revision}`. Oba commity
  pojawiają się dopiero po sprawdzeniu plików modelu.
- `POST /cancel/{job_id}` → zatrzymuje trening.
- `GET /models/{job_id}/path` → ścieżka artefaktu po sukcesie.
- `POST /export` → scala adapter z modelem bazowym, stan podaje
  `GET /export_status/{export_id}`.

Jedna usługa prowadzi jeden trening naraz. Kolejny dostaje odpowiedź 429.

### Przykład - LoRA SFT

```bash
curl -X POST http://localhost:8200/train -H 'content-type: application/json' -d '{
  "base_model": "Qwen/Qwen3.5-0.8B",
  "base_revision": "<commit, 40 znaków>",
  "method": "lora",
  "objective": "sft",
  "train_data": [
    {"prompt": "Stolica Polski?", "response": "Warszawa."},
    {"messages": [{"role":"user","content":"2+2?"},{"role":"assistant","content":"4"}]},
    {"text": "Dowolny ciąg tekstu do treningu."}
  ],
  "hyperparams": {"epochs": 1, "lr": 0.0002, "lora_r": 16},
  "output_dir": "/data/adapters/run1",
  "merge_adapter": true
}'
```

### Przykład - DPO

Rekordy muszą zawierać `prompt`, `chosen`, `rejected`:

```json
{
  "base_model": "Qwen/Qwen3.5-0.8B",
  "base_revision": "<commit, 40 znaków>",
  "method": "qlora",
  "objective": "dpo",
  "train_data": [
    {"prompt": "...", "chosen": "...", "rejected": "..."}
  ],
  "output_dir": "/data/adapters/dpo1"
}
```

## Metody i dane

| `method` | Co robi |
|----------|---------|
| `lora`   | LoRA na bf16 modelu bazowym |
| `qlora`  | LoRA na 4-bit (nf4 + double quant) - najmniejsze VRAM |
| `full`   | pełny fine-tune wszystkich wag |

Rekordy SFT akceptują trzy kształty: `{text}`, `{prompt,response}` albo
`{messages:[{role,content}]}` (chat template tokenizera, gdy dostępny).
Artefakty (adapter, opcjonalnie `merged/`) trafiają do `output_dir`.
