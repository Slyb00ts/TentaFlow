# =============================================================================
# Plik: Dockerfile
# Opis: Kontener tabularnego serwera treningowego AutoGluon (ensemble drzew:
#       LightGBM/CatBoost/XGBoost). Tylko CPU. Serwer FastAPI nasłuchuje na :8201.
# =============================================================================

FROM python:3.11-slim

# libgomp1 jest wymagane przez LightGBM/XGBoost (OpenMP) w obrazie slim.
RUN apt-get update \
    && apt-get install -y --no-install-recommends libgomp1 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Core builds every image from the root of the bundle, the parent of
# tentaflow-containers/, so the paths start there. The native service has copies
# of its own (training/python/autogluon-training/).
COPY tentaflow-containers/training/docker/autogluon-training/requirements.lock /app/requirements.lock
RUN pip install --no-cache-dir -r /app/requirements.lock

COPY tentaflow-containers/training/docker/autogluon-training/server.py /app/server.py

EXPOSE 8201

HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \
    CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8201/health')" || exit 1

CMD ["uvicorn", "server:app", "--host", "0.0.0.0", "--port", "8201"]
