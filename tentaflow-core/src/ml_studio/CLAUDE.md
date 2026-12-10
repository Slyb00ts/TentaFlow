# ML Studio

## ML Studio training tracks

`tentaflow-core/src/ml_studio/` drives three vision tracks off ONE COCO dataset, each with its
own Python training service under `tentaflow-containers/training/`:

| Track | Core driver | Service | Artifact |
|-------|-------------|---------|----------|
| detection (17 ADR classes) | `train_recognition.rs` | `rfdetr-training` :8202 | RF-DETR checkpoint |
| attribute classifier (`stan`) | `train_classifier.rs` | `classifier-training` :8203 | ONNX timm |
| OCR reader (`kod`) | `train_ocr.rs` | `ocr-training` :8204 | `adr_ocr.onnx` + alphabet |

**The `approved` gate is mandatory for every track.** Only images with `approved: true` enter
training; unreviewed auto-label predictions (`predicted: true`) must never train the model on
its own output. Detection filters in `pool_splits` (Core), the other tracks in `_collect_*` of
the service. A dataset where NO image has an `approved` field never passed our editor (external
COCO) and is used whole.

OCR trains on plate ROWS: an `ocr` attribute value `<kemler>/<UN>` (e.g. `99/3257`) labels the
top and bottom row, cut with the same 6% gap as runtime (`SPLIT_MARGIN` in `vision/adr_ocr.rs`).
Real rows are mixed with synthetics generated from the deployment's `adr-list.json`
(`synthetic_per_epoch`, `real_repeat`). On success Core immediately calls `/export` - the
artifact is ONNX + alphabet, not a torch checkpoint, and the service rejects an export that
diverges numerically from the model. `scripts/train-adr-ocr/` is only an eval harness.

Cancellation: `MlStudioTrainCancelRequest` (one variant for all tracks) → flag in `live_view`
+ service `POST /cancel/{job_id}`, and mesh command `MlTrainCancel` for remote training.
RF-DETR and LLM cancel by killing the child process (`RFDETR.train()` is one blocking call);
classifier and OCR cancel cooperatively per batch. A run orphaned by a Core restart is closed
by `reconcile_orphan_local_run` - the `register_local_run` marker distinguishes "we supervise
this" from "nobody watches this", with no time heuristics.
