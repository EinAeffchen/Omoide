//! Ports of the database-free cases of `tests/test_tagging.py` and
//! `tests/test_tag_detection.py`.

use super::*;
use ndarray::array;
use std::cell::RefCell;

/// An encoder that maps every prompt to `[1, 0]` and records the prompts.
struct Recorder(RefCell<Vec<String>>);

impl TextEncoder for Recorder {
    fn encode_texts(&self, texts: &[&str]) -> Result<Array2<f32>, MlError> {
        self.0
            .borrow_mut()
            .extend(texts.iter().map(|t| (*t).to_owned()));
        let mut out = Array2::zeros((texts.len(), 2));
        out.column_mut(0).fill(1.0);
        Ok(out)
    }
}

fn recorder() -> Recorder {
    Recorder(RefCell::new(Vec::new()))
}

fn no_ram() -> Result<RamTagger, MlError> {
    Err(MlError::Model("not used".into()))
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn common_subject_does_not_have_to_be_a_library_outlier() {
    let scores = [0.28f32, 0.31, 0.34, 0.37, 0.40];
    let sample = Array2::from_shape_fn((5, 2), |(i, j)| {
        if j == 0 {
            scores[i]
        } else {
            (1.0 - scores[i] * scores[i]).sqrt()
        }
    });
    let t = calibrate_tag_thresholds(array![[1.0f32, 0.0]].view(), sample.view());
    assert!(t[0] < 0.35 && t[0] > 0.20 - 1e-6);
}

#[test]
fn calibration_keeps_unrelated_low_scores_below_cutoff_and_ignores_the_library() {
    let eye = array![[1.0f32, 0.0], [0.0, 1.0]];
    let t = calibrate_tag_thresholds(
        eye.view(),
        array![[0.02f32, 0.08], [0.04, 0.09], [0.03, 0.10]].view(),
    );
    assert!(t.iter().all(|v| *v > 0.10));
    for sample in [Array2::<f32>::zeros((0, 2)), array![[0.35f32, 0.2]]] {
        assert!(
            calibrate_tag_thresholds(eye.view(), sample.view())
                .iter()
                .all(|v| *v == SIMILARITY_THRESHOLD as f32)
        );
    }
    let left = calibrate_tag_thresholds(eye.view(), array![[0.1f32, 0.9], [0.1, 0.8]].view());
    let right = calibrate_tag_thresholds(eye.view(), array![[0.9f32, 0.1], [0.8, 0.1]].view());
    assert_eq!(left, right);
}

#[test]
fn basic_people_tags_are_in_default_vocabulary() {
    for tag in ["person", "man", "woman"] {
        assert!(DEFAULT_TAGS.contains(&tag));
    }
}

#[test]
fn labeled_threshold_uses_positive_and_negative_examples() {
    let scores = [0.19, 0.20, 0.21, 0.22, 0.08, 0.09, 0.10, 0.11];
    let labels = [true, true, true, true, false, false, false, false];
    let t = fit_tag_threshold(&scores, &labels, 0.25, 0.9, 4);
    assert!(t > 0.11 && t < 0.19, "{t}");
    assert_eq!(
        fit_tag_threshold(&scores[..4], &labels[..4], SIMILARITY_THRESHOLD, 0.9, 4),
        SIMILARITY_THRESHOLD
    );
}

#[test]
fn unreliable_or_nonfinite_examples_do_not_force_a_cutoff() {
    let mut scores = vec![0.2; 8];
    scores.extend([f64::NAN, f64::INFINITY]);
    let mut labels = vec![true; 4];
    labels.extend([false; 4]);
    labels.extend([true, false]);
    assert_eq!(fit_tag_threshold(&scores, &labels, 0.27, 0.9, 4), 0.27);
}

fn edge_image() -> RgbImage {
    RgbImage::from_fn(80, 20, |x, _| {
        if x < 20 {
            image::Rgb([255, 0, 0])
        } else if x >= 60 {
            image::Rgb([0, 0, 255])
        } else {
            image::Rgb([0, 0, 0])
        }
    })
}

#[test]
fn full_view_keeps_both_edges() {
    let views = make_tag_views(&edge_image(), PhotoViews::Full);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].dimensions(), (448, 448));
    assert!(views[0].pixels().any(|p| p.0 == [255, 0, 0]));
    assert!(views[0].pixels().any(|p| p.0 == [0, 0, 255]));
}

#[test]
fn multiple_views_are_bounded_and_cover_the_edges() {
    let views = make_tag_views(&edge_image(), PhotoViews::Multi);
    assert_eq!(views.len(), 4);
    assert!(views[2].pixels().all(|p| p.0 == [255, 0, 0]));
    assert!(views[3].pixels().all(|p| p.0 == [0, 0, 255]));
}

#[test]
fn brief_video_subject_survives_scene_aggregation() {
    // get_tagging_vectors drops the non-finite scene vector before this.
    let stored = array![[1.0f32, 0.0], [-1.0, 0.0], [-1.0, 0.0]];
    let scores = aggregate_tag_scores(array![[1.0f32, 0.0]].view(), stored.view());
    assert_eq!(scores.to_vec(), [1.0]);
    assert_eq!(
        aggregate_tag_scores(array![[1.0f32, 0.0]].view(), Array2::zeros((0, 2)).view()).to_vec(),
        [-1.0]
    );
}

#[test]
fn synonyms_and_custom_descriptions_are_separate_prompts() {
    let enc = recorder();
    let mut custom = IndexMap::new();
    custom.insert("holiday".to_owned(), strings(&["a family on vacation"]));
    let vectors = build_tag_vector_map(
        &strings(&["restaurant / cafe / bar", "holiday"]),
        &custom,
        &enc,
    )
    .unwrap();
    let seen = enc.0.borrow();
    assert!(!seen.iter().any(|p| p.contains(" / ")));
    assert!(seen.contains(&"a photo of a cafe".to_owned()));
    assert!(seen.contains(&"a photo of a family on vacation".to_owned()));
    assert_eq!(vectors["holiday"].to_vec(), [1.0, 0.0]);
    let mut blank = IndexMap::new();
    blank.insert("dog".to_owned(), strings(&[" "]));
    assert_eq!(tag_descriptions("dog", &blank), strings(&["a dog", "dogs"]));
}

#[test]
fn descriptions_split_slash_labels_like_re_split() {
    let none = IndexMap::new();
    assert_eq!(
        tag_descriptions("travel / trip", &none),
        strings(&["travel", "trip"])
    );
    assert_eq!(tag_descriptions("a/b", &none), strings(&["a/b"]));
    assert_eq!(
        tag_descriptions("x  /\t y / / z", &none),
        strings(&["x", "y", "/ z"])
    );
    assert_eq!(
        sanitize_custom_tag_list(&[" Dog ", "dog", "", "Cat"]),
        strings(&["Dog", "Cat"])
    );
}

#[test]
fn user_cutoff_override_is_kept_for_custom_tag_descriptions() {
    let mut settings = TaggingSettings::default();
    settings
        .tag_descriptions
        .insert("dog".into(), strings(&["a running dog"]));
    let recipe = feature_recipe("xlm-roberta-base-ViT-B-32", settings.photo_views) + ":prompts-v2";
    let mut cut = IndexMap::new();
    cut.insert("dog".to_owned(), 0.33);
    settings.calibrated_thresholds.insert(recipe, cut);
    let detector = TagDetector::new(
        &strings(&["dog"]),
        &settings,
        "xlm-roberta-base-ViT-B-32",
        &recorder(),
        no_ram,
    )
    .unwrap();
    assert!((f64::from(detector.thresholds[0]) - 0.33).abs() < 1e-6);
}

#[test]
fn presets_apply_unless_the_tag_has_custom_descriptions() {
    let settings = TaggingSettings::default();
    let d = TagDetector::new(
        &strings(&["Dog", "home"]),
        &settings,
        "xlm-roberta-base-ViT-B-32",
        &recorder(),
        no_ram,
    )
    .unwrap();
    assert_eq!(
        d.signature,
        "xlm-roberta-base-ViT-B-32:views-v1:center:prompts-v2"
    );
    assert_eq!(d.thresholds, [0.1580083f32, 0.2]);
    let mut custom = TaggingSettings::default();
    custom
        .tag_descriptions
        .insert("DOG".into(), strings(&["a dog"]));
    let d = TagDetector::new(
        &strings(&["dog"]),
        &custom,
        "xlm-roberta-base-ViT-B-32",
        &recorder(),
        no_ram,
    )
    .unwrap();
    assert_eq!(d.thresholds, [0.2f32]);
}

#[test]
fn every_search_model_has_center_presets_for_the_lab_objects() {
    for model in omoide_config::ClipModel::ALL {
        let signature = format!("{}:views-v1:center:prompts-v2", model.model_name());
        let presets = clip_presets(&signature);
        assert_eq!(presets.len(), 14, "{signature}");
        let mut names = BTreeSet::new();
        for &(tag, value) in presets {
            assert!(names.insert(tag));
            assert!((0.0..1.0).contains(&value));
        }
        assert!(names.contains("dog") && names.contains("person") && names.contains("cat"));
    }
    assert!(clip_presets("ViT-L-14:views-v1:multi:prompts-v2").is_empty());
}

#[test]
fn registered_indexes_share_presets_but_keep_distinct_feedback_and_overrides() {
    let mut settings = TaggingSettings::default();
    let name = "xlm-roberta-base-ViT-B-32";
    let indexed = format!("{name}/7");
    let signature = format!("{name}:views-v1:center:prompts-v2");
    let local = format!("{indexed}:views-v1:center:prompts-v2");
    settings.calibrated_thresholds.insert(
        signature,
        IndexMap::from([("cat".into(), 0.32), ("bird".into(), 0.31)]),
    );
    settings
        .calibrated_thresholds
        .insert(local.clone(), IndexMap::from([("cat".into(), 0.35)]));
    settings
        .tag_descriptions
        .insert("horse".into(), strings(&["a pony"]));
    let d = TagDetector::for_index(
        &strings(&["dog", "cat", "bird", "horse", "home"]),
        &settings,
        name,
        &indexed,
        &recorder(),
        no_ram,
    )
    .unwrap();
    assert_eq!(d.recipe, format!("{indexed}:views-v1:center"));
    assert_eq!(d.signature, local);
    assert_eq!(d.thresholds, [0.1580083, 0.35, 0.31, 0.20, 0.20]);
}

#[test]
fn feedback_calibrates_only_unoverridden_tags() {
    let settings = TaggingSettings::default();
    // "cat" has no preset under this model name.
    let mut d = TagDetector::new(
        &strings(&["cat"]),
        &settings,
        "other-model",
        &recorder(),
        no_ram,
    )
    .unwrap();
    let rows: Vec<ClipFeedback> = [0.19f32, 0.2, 0.21, 0.22, 0.08, 0.09, 0.1, 0.11]
        .iter()
        .enumerate()
        .map(|(i, s)| ClipFeedback {
            tag: "cat".into(),
            accepted: i < 4,
            vectors: array![[*s, (1.0 - s * s).sqrt()]],
        })
        .collect();
    d.learn_thresholds(&rows);
    assert!(d.thresholds[0] < 0.19, "{:?}", d.thresholds);
    let mut overridden_settings = TaggingSettings::default();
    let mut cut = IndexMap::new();
    cut.insert("cat".to_owned(), 0.33);
    overridden_settings
        .calibrated_thresholds
        .insert(d.signature.clone(), cut);
    let mut o = TagDetector::new(
        &strings(&["cat"]),
        &overridden_settings,
        "other-model",
        &recorder(),
        no_ram,
    )
    .unwrap();
    o.learn_thresholds(&rows);
    assert!((f64::from(o.thresholds[0]) - 0.33).abs() < 1e-6);
}

#[test]
fn ram_failure_keeps_clip_predictions() {
    let settings = TaggingSettings {
        backend: TaggingBackend::Hybrid,
        ..TaggingSettings::default()
    };
    let d = TagDetector::new(&strings(&["dog"]), &settings, "m", &recorder(), no_ram).unwrap();
    assert!(d.ram.is_none());
    let preds = d.predict_vectors(array![[1.0f32, 0.0]].view());
    assert!(preds["dog"].matched());
    assert_eq!(preds["dog"].source, "m:views-v1:center:prompts-v2");
}

#[test]
fn margin_max_keeps_the_first_best() {
    assert_eq!(
        first_max_by_margin(&[(0.5, 0.4), (0.9, 0.8), (0.3, 0.1)]),
        Some((0.3, 0.1))
    );
    assert_eq!(
        first_max_by_margin(&[(0.5, 0.4), (0.9, 0.8)]),
        Some((0.5, 0.4))
    );
    assert_eq!(first_max_by_margin(&[]), None);
}
