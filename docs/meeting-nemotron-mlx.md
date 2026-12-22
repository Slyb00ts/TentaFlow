# Nemotron Streaming w Meeting Bocie

Natywny bot na Apple Silicon może rozpoznawać polską mowę przez
[MLX Audio](https://github.com/Blaizzy/mlx-audio/tree/main/mlx_audio/stt/models/nemotron_asr).
W ustawieniach Meeting Bota włącz **Nemotron 3.5 Streaming · MLX** i zapisz
wybór. Obowiązuje od kolejnego wejścia na spotkanie i dotyczy konta, które
zaprosiło bota. Czat audio zachowuje własny model STT.

## Instalacja na węźle

Proces węzła musi mieć w PATH program uv i dostęp do Pythona 3.12.
Bot uruchamia lokalny proces dekodera z zależnościami określonymi w
`tentaflow-containers/agents/native/teams-bot/src/nemotron.rs`. Pierwszy
start może wymagać pobrania pakietów. Wagi należy zainstalować przed
wejściem na spotkanie. Ustaw MODELS_DIR na katalog modeli tego węzła.

```bash
export MODELS_DIR="$PWD/.runtime/models"
uv run --no-project --python 3.12 --with huggingface-hub python - <<'PY'
import os
from pathlib import Path
from huggingface_hub import snapshot_download

name = "nemotron-3.5-asr-streaming-0.6b"
snapshot_download(
    repo_id=f"mlx-community/{name}",
    local_dir=Path(os.environ["MODELS_DIR"]) / "engine-assets" / "teams-bot" / name,
    allow_patterns=["config.json", "model.safetensors", "tokenizer.model", "vocab.txt"],
)
PY
```

Po wejściu sprawdź w logu węzła komunikat `Streaming STT ready`.
Komunikat `Nemotron transcript finalized` podaje liczbę znaków po
zakończeniu wypowiedzi. Model przetwarza kolejne porcje mowy w trakcie
wypowiedzi. Dekoder rozpoczyna nową sesję rozpoznawania przy kolejnej
wypowiedzi, aby oddzielić rozmówców. Bot ocenia wywołanie dopiero na
gotowym tekście. Ustawienie 560 ms określa okno modelu. Na opóźnienie
odpowiedzi wpływają także detekcja końca mowy, LLM i synteza.

## Zapis i porównanie

W **Ustawienia → ML Studio · Audio** wybierz projekt audio, zaznacz
źródła i zapisz. Przed włączeniem zapisu na spotkaniach poinformuj
uczestników i uzyskaj potrzebne zgody. Zapis obejmuje także wypowiedzi
bez wywołania bota. Właściciel i edytorzy projektu mogą odsłuchiwać
zapisane fragmenty. Wyłączenie zapisu zachowuje istniejące próbki.

Przy włączonym zapisie spotkań to samo audio trafia również do usługi
wskazanej przez alias STT. Sprawdź miejsce uruchomienia tej usługi przed
włączeniem zapisu. Wynik porównawczy pojawia się w **Nagrania i korekty**.
Tylko główny wynik Nemotronu trafia do rozmowy i mechanizmu wybudzania.
Korekta dotyczy zbioru treningowego. Trening Whisper LoRA i eksport WAV
z manifestem JSONL uwzględniają wyłącznie zatwierdzone próbki.
