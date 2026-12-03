# Tag detection evaluation

The lightweight default remains CLIP with a center crop. Model-specific object cutoffs and clearer descriptions improve its balance of missed and incorrect tags in this benchmark. Full-image and multiple-view modes are available for subjects near image edges. RAM++ provides the largest measured improvement and remains optional because it needs additional weights and more inference time.

## Results on independent images

Cutoffs were fitted on 128 COCO training images and evaluated on 139 separate COCO2017 validation images. The validation sample contains ten images for each priority category before deduplication. It therefore has more examples of the selected objects than a random photo collection.

The 14 evaluated categories are person, bicycle, car, bus, bird, cat, dog, horse, bottle, banana, pizza, chair, potted plant, and laptop. Precision measures how many assigned tags are correct; recall measures how many present categories are found. These results concern category presence, not object counts.

| Detector | Precision | Recall | F1 |
| --- | ---: | ---: | ---: |
| Previous CLIP prompts and library-relative cutoff | 70.2% | 40.2% | 51.1% |
| CLIP center crop with descriptions and measured cutoffs | 75.0% | 47.0% | 57.8% |
| CLIP full image with measured cutoffs | 74.2% | 39.9% | 51.9% |
| CLIP multiple views with measured cutoffs | 74.0% | 46.6% | 57.2% |
| RAM++ FP16 with published cutoffs and CLIP fallback | 96.4% | 57.7% | 72.2% |
| RAM++ FP16 with measured cutoffs and CLIP fallback | 95.8% | 64.4% | 77.0% |

CLIP cutoffs use an 80% training precision target; RAM cutoffs use 90%. Neither target is a promised accuracy level. Each tag needs at least four positive and four negative training examples; sparse CLIP classes use a pooled training cutoff and sparse RAM classes retain the published cutoff. RAM supports 13 of these exact category names; potted plant uses CLIP. The starting presets are in `app/tagging_presets.py`.

The prior 0.45 and recently reduced 0.30 calibration ceilings produced identical results here. Simply lowering that ceiling did not solve detection quality in this sample.

## Runtime and choice of defaults

On this Windows machine, using ONNX Runtime with DirectML and CPU fallback, image encoding averaged about 16 ms for CLIP center crops, 13 ms for full images, and 38 ms for multiple views. A RAM++ FP16 image/tag pass averaged 403 ms. These measurements exclude model loading and database work. Center mode can reuse an existing search embedding, and subsequent custom-tag runs reuse cached features and RAM scores.

On the initial 128-image pilot, quantized RAM took 132 seconds and FP16 RAM took 50 seconds. FP16 is the preferable tested variant on this machine. CPU-only smoke tests also completed for both variants, but those short runs do not establish CPU throughput.

Multiple views did not improve the aggregate result enough to justify their extra cost as a default. They remain useful to test on collections with off-center subjects. RAM++ weights and label embeddings occupy roughly 908 MB for FP16; the optional model is not bundled with the application.

## Corrections and video behavior

Removing a media tag records an explicit rejection. Both import processing and custom-tag jobs honor it. Adding the tag again clears the rejection and makes the tag manual, so reclassification preserves it. Existing manual tags are retained and migrated as positive feedback. Missing tags are never treated as negative training examples.

Future tagging runs can fit cutoffs from explicit feedback when enough positive and negative examples exist. Calibration is specific to the model and image-view recipe. Explicit configured cutoffs take precedence over learned values. Changing a tag's descriptions bypasses its built-in preset unless an explicit cutoff is supplied.

Tags with custom descriptions use CLIP so the requested wording is respected, even when RAM has a category with the same name.

Videos use the strongest score across stored scene embeddings instead of a score against their averaged embedding. This preserves brief appearances. RAM++ currently handles photos; video scenes use CLIP. Video presence was checked with regression tests and eight copied real video records, rather than a labeled video accuracy benchmark.

An isolated profile at `.data/tagging-lab/profile` exercised 43 copied library records, fresh schema migration, normal processing, custom-tag background jobs, and rejection/rerun/manual-restore behavior. The active profile and original photos were unchanged. A small thumbnail review served as a spot check; it is not a representative accuracy study. COCO supplies no man/woman labels, so these experiments make no quantitative claim about those tags.

## Reproduce the comparison

Use the project's Python environment from the repository root. Downloads and image samples remain under the ignored `.data/tagging-lab` directory. No user photos are uploaded.

```powershell
.venv\Scripts\python.exe scripts/tagging_lab_setup.py --download --ram-model fp16 --validation
.venv\Scripts\python.exe scripts/evaluate_tagging.py --clip-model-dir <cached-CLIP-model-directory> --ram-model .data\tagging-lab\ram\onnx\vision_model_fp16.onnx --validation
.venv\Scripts\python.exe scripts/export_tagging_calibration.py
```

`evaluate_tagging.py` saves per-category results, scores, training/test membership, and runtime measurements in the lab directory. Add `--recompute` to refresh inference caches. `export_tagging_calibration.py` uses only training rows. Aggregate results without private paths are retained in [tagging-benchmark.json](tagging-benchmark.json).

To prepare a library sample, run `tagging_lab_setup.py --source-profile <profile-directory>`. Review the sampled thumbnails and supply `.data/tagging-lab/library-labels.json` before running `evaluate_library_tagging.py` with the same model arguments. That script verifies its destination is inside the lab, disables automatic scanning and sidecar writes, reads source records through a read-only SQLite connection, and writes only the lab profile.

In Tagging settings, choose **RAM++ and CLIP**, leave **RAM++ model file** blank, and save. Omoide downloads the FP16 model and supporting files (about 908 MB) in the background and shows progress or errors in settings. Files are cached under `models/ram/recognize-anything-plus-model-ONNX`; subsequent runs work offline. Downloads use a pinned model revision, verify file sizes and SHA-256 checksums, and replace files only after verification. Missing or damaged files are fetched again. Saving settings again retries a failed download; tagging also retries when loading RAM++.

The model-file field remains an optional local override. For an override, keep `tag_embeddings.npy`, `ram_tag_list.txt`, and `ram_tag_list_threshold.txt` together in the model directory above `onnx`. Omoide does not replace an explicit custom model path or download into its directory. Configurations can also provide `tag_descriptions` and `calibrated_thresholds`, keyed by the detector signature. Re-run Auto Tags with force to reclassify existing media; manual tags and rejections remain protected.

## Model and data sources

- [Recognize Anything authors and original models](https://github.com/xinyu1205/recognize-anything)
- [RAM++ ONNX export and preprocessing contract](https://huggingface.co/AX1Y2JP/recognize-anything-plus-model-ONNX)
- [COCO dataset](https://cocodataset.org/)
- [COCO128 image and annotation archive](https://github.com/ultralytics/assets/releases/download/v0.0.0/coco128.zip)
- [COCO2017 validation mirror](https://huggingface.co/datasets/merve/coco)

RAM++ was pretrained on large image collections including COCO. The validation images are separate from cutoff fitting; this comparison does not establish novelty relative to every pretrained model's data. Subjective tags and other CLIP models need their own evaluation.
