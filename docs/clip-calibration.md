# Text search and automatic tagging

In **Configuration → AI → Text search strictness**, each model has an optional override. Clear the field to use its default. Higher numbers return fewer matches. Changes apply to text searches of photos and scenes as soon as settings are saved. They do not require rebuilding the index.

| Active model | Default | Search precision | Search recall |
| --- | ---: | ---: | ---: |
| XLM-RoBERTa Base ViT-B-32 | 0.70 | 64.2% | 43.4% |
| XLM-RoBERTa Large ViT-H-14 | 0.68 | 79.3% | 38.1% |
| ViT-B-32 | 0.76 | 74.8% | 29.5% |
| ViT-L-14 | 0.74 | 63.4% | 37.0% |

The active index determines which setting is used, including during a background build. The legacy `ai.min_search_dist` value of 0.80 selects automatic defaults because earlier versions wrote that value to every new profile. Other legacy values apply to `ai.clip_model`. Explicit entries in `ai.search_overrides` take precedence, including an intentional 0.80.

```yaml
ai:
  search_overrides:
    xlm-roberta-base-ViT-B-32: 0.68
    ViT-B-32: 0.80
```

Both global and person-filtered text searches use L2 distance on unit vectors. For strictness `s`, distance must be below `2 - s`, equivalent to cosine similarity above `1 - (2 - s)² / 2`. Uploaded-image search and similar media still use `ai.min_similarity_dist`.

## Choosing a tagger

Center-view CLIP is the default. It can reuse a current search embedding. For stronger object detection, select **RAM++ and CLIP** in Tagging. This adds a separate photo pass when RAM++ scores are missing. Existing scores are reused for unchanged photos and the same RAM++ model. Videos, unsupported labels and custom descriptions use CLIP. Reprocessing existing media requires rerunning Auto Tags. Manual tags and explicit rejections are preserved.

| Center view | Tag precision | Tag recall | Correct | Incorrect |
| --- | ---: | ---: | ---: | ---: |
| Base, fixed 0.20 | 94.1% | 22.8% | 64 | 4 |
| Base, calibrated | 86.0% | 30.6% | 86 | 14 |
| Large, calibrated | 92.6% | 44.5% | 125 | 10 |
| ViT-B-32, calibrated | 88.8% | 28.1% | 79 | 10 |
| ViT-L-14, calibrated | 90.8% | 42.3% | 119 | 12 |
| RAM++ FP16 with Base fallback | 95.8% | 64.4% | 181 | 8 |

The CLIP presets cover 14 exact object names in center mode. Base also has full and multi-view presets. Only `person`, `cat` and `dog` overlap the default vocabulary. For example, `car / vehicle` has different prompts from `car`. Unmeasured combinations retain the configured fallback. Presets are shared by model, view and prompt version. Cached vectors and learned feedback stay tied to the index. Explicit calibration overrides feedback, with index-specific entries taking priority over model entries.

## Reproducing the comparison

From `rust/`, run the following with local ONNX exports and the tagging lab available.

```sh
cargo test -p parity --test tagging_eval model_calibration -- --ignored --nocapture
```

Set `OMOIDE_TAGGING_LAB` and `OMOIDE_TEST_MODELS_DIR` to override the local paths. The comparison uses cached exports only, preferring pinned revisions. Set `OMOIDE_EVAL_CLIP_REPO` to one export repository to limit the run. The original `tagging_accuracy_not_worse_than_python` test runs live RAM++ inference. The model comparison reuses the lab's CPU RAM++ scores or the saved validation predictions, with CLIP fallback for potted plant.

The tables use 14 COCO object names, 128 training images and 139 separate, class-enriched validation images. Counts pool all query–image pairs. Search uses plain object names. The lab also reports short phrases and checks 78 positive caption matches across 13 everyday queries. Captions are incomplete, so their omissions are excluded from precision estimates. The sample helped select the defaults and is too small to predict accuracy on a personal library.

CLIP calibration fits the highest recall meeting a training precision target, using a pooled cutoff for sparse categories. Base uses 80% with 90% for person to reduce false positives. Large and ViT-L-14 use 85%, and ViT-B-32 uses 90%. For ViT-B-32 the stricter setting trades recall for fewer incorrect automatic tags. Runtime feedback uses the user's separate precision setting.
