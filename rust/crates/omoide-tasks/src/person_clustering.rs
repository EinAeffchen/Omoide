//! The `cluster_persons` task (`app/tasks/person_clustering.py`) with its
//! merge pass (`person_merging.py`), the leftover matching pass
//! (`face_matching.py`) and the relationship rebuild (`relationships.py`).
//!
//! HDBSCAN finds candidate groups. Clear, sufficiently frontal faces establish
//! identities. Other views can match them later. Recheck duplicates after
//! those assignments change the centroids, before rebuilding relationships.

use crate::concurrency::heavy_writer;
use crate::media_processing::{TaskError, is_task_cancelled};
use crate::pipeline::mark_crashed;
use crate::processor::Context;
use crate::processors::faces::{iou, stored_bbox_to_xyxy};
use crate::session::Session;
use crate::state::{clear_task_progress, set_task_progress, set_task_progress_extras};
use indexmap::IndexMap;
use omoide_config::FaceRecognitionSettings;
use omoide_db::repo::clustering::{self as repo, SeedFilter};
use omoide_db::repo::persons;
use omoide_db::repo::tasks::{self, status};
use omoide_db::vectors::{StoredVector, distance_to_similarity, vector_from_stored};
use omoide_ml::cluster::prototypes::{
    compute_person_prototypes, match_chunk_with_thresholds, matching_threshold, pool_video_tracks,
    prototype_count,
};
use omoide_ml::cluster::{
    CwSettings, HdbscanSettings, chinese_whispers, cluster_embeddings_hdbscan,
    group_faces_by_cluster, summarize_labels,
};
use omoide_ml::cv::np_pairwise_sum_f32;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

/// `_load_person_prototype_matrix`'s `per_person_cap`.
const PROTOTYPE_CAP_PER_PERSON: usize = 64;
/// `_match_unassigned_to_existing`'s chunk size.
const MATCH_CHUNK: usize = 512;
/// `matching_cancel_check_every` (not a setting; Python's getattr default).
const MATCH_CANCEL_CHECK_EVERY: usize = 8;

fn seed_filter(fr: &FaceRecognitionSettings) -> SeedFilter {
    SeedFilter {
        min_det_score: fr.cluster_seed_min_det_score,
        min_frontality: fr.cluster_seed_min_frontality,
    }
}

/// A profile view can be a good match but a poor reference. Require the
/// detector confidence of the strict preset and a nose in the middle half
/// of the eye line for reference faces. Respect stricter user thresholds.
fn reference_filter(fr: &FaceRecognitionSettings) -> SeedFilter {
    SeedFilter {
        min_det_score: fr.cluster_seed_min_det_score.max(0.65),
        min_frontality: fr.cluster_seed_min_frontality.max(0.5),
    }
}

/// Face ids and their embeddings (`n × dim`, float32 as stored).
#[derive(Debug, Default, Clone)]
pub struct FaceBatch {
    pub ids: Vec<i64>,
    pub embeddings: Vec<f32>,
    pub dim: usize,
    quality: Vec<(Option<f64>, Option<f64>)>,
    last_scanned_id: Option<i64>,
    scanned: usize,
}

impl FaceBatch {
    fn row(&self, i: usize) -> &[f32] {
        &self.embeddings[i * self.dim..(i + 1) * self.dim]
    }
}

/// `fetch_faces_and_embeddings`: unassigned faces after `last_id`; vectors
/// that are missing, empty, non-finite or all zero are skipped.
pub fn fetch_faces(
    s: &mut Session,
    last_id: i64,
    limit: i64,
    seed: Option<SeedFilter>,
) -> Result<FaceBatch, TaskError> {
    let rows = s.run(move |c| Box::pin(repo::unassigned_faces(c, last_id, limit, seed)))?;
    let mut batch = FaceBatch {
        last_scanned_id: rows.last().map(|row| row.0),
        scanned: rows.len(),
        ..FaceBatch::default()
    };
    for (id, blob, score, frontality) in rows {
        let Some(v) = vector_from_stored(StoredVector::Blob(&blob)) else {
            continue;
        };
        if v.is_empty() || !v.iter().all(|x| x.is_finite()) || v.iter().all(|x| *x == 0.0) {
            continue;
        }
        if batch.dim == 0 {
            batch.dim = v.len();
        } else if v.len() != batch.dim {
            tracing::warn!(
                "Skipping face {id}: embedding size {} != {}",
                v.len(),
                batch.dim
            );
            continue;
        }
        batch.ids.push(id);
        batch.quality.push((score, frontality));
        batch.embeddings.extend(v);
    }
    Ok(batch)
}

/// How a batch of unassigned faces is clustered.
///
/// Python used Chinese Whispers in the desktop build only because HDBSCAN
/// wasn't reliable in the frozen binary. The port runs HDBSCAN everywhere
/// (F356): on a Full-profile copy it made 12 identification errors instead
/// of 20, split far fewer people, and ran 6× faster. Chinese Whispers stays
/// for the Python parity tests, which check the rest of the pipeline exactly
/// on its deterministic labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterAlgorithm {
    Hdbscan,
    /// Replay the original Python pipeline against its frozen fixtures.
    ReferenceHdbscan,
    ChineseWhispers,
}

impl ClusterAlgorithm {
    fn seed(self, fr: &FaceRecognitionSettings) -> SeedFilter {
        match self {
            Self::Hdbscan => reference_filter(fr),
            Self::ReferenceHdbscan | Self::ChineseWhispers => seed_filter(fr),
        }
    }
}

/// `_cluster_embeddings`.
pub fn cluster_labels(
    fr: &FaceRecognitionSettings,
    algorithm: ClusterAlgorithm,
    batch: &FaceBatch,
) -> Result<Vec<i64>, TaskError> {
    let n = batch.ids.len();
    if algorithm == ClusterAlgorithm::ChineseWhispers {
        let cw = CwSettings {
            k_neighbors: fr.cw_k_neighbors.max(0) as usize,
            threshold: fr.cw_threshold,
            iterations: fr.cw_iterations.max(0) as usize,
            mutual_nn: true,
            min_member_similarity: fr.cw_min_member_similarity,
        };
        return Ok(chinese_whispers(&batch.embeddings, n, batch.dim, &cw));
    }
    let hs = HdbscanSettings {
        person_min_face_count: fr.person_min_face_count,
        min_cluster_size: fr.hdbscan_min_cluster_size,
        min_samples: fr.hdbscan_min_samples,
        cluster_selection_method: fr.hdbscan_cluster_selection_method.clone(),
        cluster_selection_epsilon: fr.hdbscan_cluster_selection_epsilon,
        min_membership_probability: fr.hdbscan_min_membership_probability,
    };
    let (mut labels, _) = cluster_embeddings_hdbscan(&batch.embeddings, n, batch.dim, &hs)
        .map_err(|e| TaskError::Failed(e.to_string()))?;
    if algorithm == ClusterAlgorithm::Hdbscan {
        // Density in the PCA projection alone does not imply that the faces
        // agree in the original embedding space.
        trim_unsupported_members(batch, &mut labels, fr.person_cluster_max_l2_radius);
    }
    Ok(labels)
}

/// Test each unit face against the direction of the *other* members.
/// A diffuse mean can be close to zero, putting unrelated faces within a
/// radius of 1.04. Including the member itself also hides small-group errors.
fn trim_unsupported_members(batch: &FaceBatch, labels: &mut [i64], radius: f64) {
    let min_cosine = (1.0 - radius * radius / 2.0) as f32;
    let unit = omoide_ml::cluster::normalize_rows(&batch.embeddings, batch.dim);
    let row = |i: usize| &unit[i * batch.dim..(i + 1) * batch.dim];
    for (_, mut members) in group_faces_by_cluster(labels, &batch.ids).into_values() {
        for _ in 0..5 {
            let mut sum = vec![0.0; batch.dim];
            for &i in &members {
                for (s, x) in sum.iter_mut().zip(row(i)) {
                    *s += x;
                }
            }
            let before = members.len();
            members.retain(|&i| {
                let mut dot = 0.0;
                let mut norm_sq = 0.0;
                for (s, x) in sum.iter().zip(row(i)) {
                    let other = s - x;
                    dot += x * other;
                    norm_sq += other * other;
                }
                let keep = norm_sq > 0.0 && dot >= min_cosine * norm_sq.sqrt();
                if !keep {
                    labels[i] = -1;
                }
                keep
            });
            if members.len() == before || members.len() < 2 {
                break;
            }
        }
    }
}

/// `embeddings.mean(axis=0)` in float32 (rows accumulate in order).
fn mean_rows(batch: &FaceBatch, rows: &[usize]) -> Vec<f32> {
    let mut sum = vec![0f32; batch.dim];
    for &r in rows {
        for (s, v) in sum.iter_mut().zip(batch.row(r)) {
            *s += v;
        }
    }
    sum.iter_mut().for_each(|s| *s /= rows.len() as f32);
    sum
}

/// The radius trim and best-face choice of `_assign_faces_to_clusters`:
/// up to five rounds drop members farther than `max_radius` (L2) from the
/// centroid. Returns the kept face ids and the profile face, or `None`
/// when fewer than `min_faces` remain.
pub fn trim_cluster(
    batch: &FaceBatch,
    face_ids: &[i64],
    rows: &[usize],
    min_faces: i64,
    max_radius: f64,
) -> Option<(Vec<i64>, i64)> {
    let mut ids = face_ids.to_vec();
    let mut rows = rows.to_vec();
    let max_radius = max_radius as f32;
    let mut trimmed = 0;
    for _ in 0..5 {
        let centroid = mean_rows(batch, &rows);
        let keep: Vec<bool> = rows
            .iter()
            .map(|&r| {
                // np.linalg.norm(axis=1): float32 squares, pairwise sum
                let sq: Vec<f32> = batch
                    .row(r)
                    .iter()
                    .zip(&centroid)
                    .map(|(a, b)| (a - b) * (a - b))
                    .collect();
                np_pairwise_sum_f32(&sq).sqrt() <= max_radius
            })
            .collect();
        if keep.iter().all(|k| *k) {
            break;
        }
        trimmed += keep.iter().filter(|k| !**k).count();
        let mut k = keep.iter();
        ids.retain(|_| *k.next().unwrap_or(&false));
        let mut k = keep.iter();
        rows.retain(|_| *k.next().unwrap_or(&false));
        if (ids.len() as i64) < min_faces {
            break;
        }
    }
    if (ids.len() as i64) < min_faces || ids.is_empty() {
        tracing::info!(
            "Skipping loose cluster ({} of {} faces left after radius trim)",
            ids.len(),
            face_ids.len()
        );
        return None;
    }
    if trimmed > 0 {
        tracing::info!(
            "Trimmed {trimmed} outlier faces (radius > {max_radius:.3}) from cluster of {}",
            face_ids.len()
        );
    }
    let centroid = mean_rows(batch, &rows);
    let mut best = 0;
    let mut best_sim = f32::NEG_INFINITY;
    for (i, &r) in rows.iter().enumerate() {
        let sim = batch
            .row(r)
            .iter()
            .zip(&centroid)
            .map(|(a, b)| f64::from(*a) * f64::from(*b))
            .sum::<f64>() as f32;
        // np.argmax: first maximum
        if sim > best_sim {
            best_sim = sim;
            best = i;
        }
    }
    let profile = ids[best];
    Some((ids, profile))
}

enum ClusterWrite {
    Cancelled,
    TooFewMedia,
    Created(i64),
}

/// `_assign_faces_to_clusters`: a person per cluster that keeps enough
/// faces after the trim and spans `person_min_media_count` media; stops
/// when the task is cancelled. Returns the new person ids.
fn assign_faces_to_clusters(
    s: &mut Session,
    fr: &FaceRecognitionSettings,
    task_id: &str,
    batch: &FaceBatch,
    labels: &[i64],
) -> Result<Vec<i64>, TaskError> {
    let clusters = group_faces_by_cluster(labels, &batch.ids);
    let mut created = Vec::new();
    for (face_ids, rows) in clusters.values() {
        if (face_ids.len() as i64) < fr.person_min_face_count {
            continue;
        }
        let Some((ids, profile)) = trim_cluster(
            batch,
            face_ids,
            rows,
            fr.person_min_face_count,
            fr.person_cluster_max_l2_radius,
        ) else {
            continue;
        };
        let (id, min_media) = (task_id.to_string(), fr.person_min_media_count);
        let outcome = s.tx(move |c| {
            Box::pin(async move {
                if tasks::status(&mut *c, &id).await?.as_deref() == Some(status::CANCELLED) {
                    return Ok(ClusterWrite::Cancelled);
                }
                let media_count = repo::distinct_media_count(&mut *c, &ids).await?;
                if media_count < min_media {
                    return Ok(ClusterWrite::TooFewMedia);
                }
                let person = repo::create_person(&mut *c, profile, media_count).await?;
                repo::set_face_person(&mut *c, &ids, person).await?;
                persons::set_face_embedding_person(&mut *c, &ids, Some(person)).await?;
                Ok(ClusterWrite::Created(person))
            })
        })?;
        match outcome {
            ClusterWrite::Cancelled => break,
            ClusterWrite::TooFewMedia => {}
            ClusterWrite::Created(person) => created.push(person),
        }
    }
    // The new persons' centroids, in one scan of the face embeddings rather
    // than one per person (L5). Nothing reads them before this point.
    if !created.is_empty() {
        let ids = created.clone();
        s.tx(move |c| Box::pin(async move { persons::rebuild_person_embeddings(c, &ids).await }))?;
    }
    Ok(created)
}

fn add_processed(s: &mut Session, task_id: &str, n: usize) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            sqlx::query(
                "UPDATE processingtask SET processed = processed + ? WHERE id = ? AND status != ?",
            )
            .bind(n as i64)
            .bind(&id)
            .bind(status::CANCELLED)
            .execute(c)
            .await
            .map(|_| ())
        })
    })?;
    Ok(())
}

fn add_total(s: &mut Session, task_id: &str, total: i64) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            sqlx::query(
                "UPDATE processingtask SET total = COALESCE(total, 0) + ? WHERE id = ? AND status != ?",
            )
            .bind(total)
            .bind(&id)
            .bind(status::CANCELLED)
            .execute(c)
            .await
            .map(|_| ())
        })
    })?;
    Ok(())
}

/// The order CPython iterates a `set` of small non-negative ints built by
/// adding `values` one by one (open addressing: 9 linear probes, then
/// perturbation; resize to `used * 4` at 60 % fill). `deque(set(...))`
/// in `merge_similar_persons` depends on it.
pub fn py_int_set_order(values: impl IntoIterator<Item = i64>) -> Vec<i64> {
    const LINEAR_PROBES: usize = 9;
    const PERTURB_SHIFT: u32 = 5;
    fn insert_clean(table: &mut [Option<i64>], key: i64) {
        let mask = table.len() - 1;
        let hash = key as u64 as usize;
        let mut perturb = hash;
        let mut i = hash & mask;
        loop {
            if table[i].is_none() {
                table[i] = Some(key);
                return;
            }
            if i + LINEAR_PROBES <= mask {
                for j in 1..=LINEAR_PROBES {
                    if table[i + j].is_none() {
                        table[i + j] = Some(key);
                        return;
                    }
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = (i.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb)) & mask;
        }
    }
    let mut table: Vec<Option<i64>> = vec![None; 8];
    let mut used = 0usize;
    for key in values {
        let mask = table.len() - 1;
        let hash = key as u64 as usize;
        let mut perturb = hash;
        let mut i = hash & mask;
        let slot = 'probe: loop {
            let probes = if i + LINEAR_PROBES <= mask {
                LINEAR_PROBES
            } else {
                0
            };
            for j in 0..=probes {
                match table[i + j] {
                    None => break 'probe Some(i + j),
                    Some(k) if k == key => break 'probe None,
                    Some(_) => {}
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = (i.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb)) & mask;
        };
        let Some(slot) = slot else { continue };
        table[slot] = Some(key);
        used += 1;
        if used * 5 >= mask * 3 {
            let minused = if used > 50_000 { used * 2 } else { used * 4 };
            let mut size = 8;
            while size <= minused {
                size <<= 1;
            }
            let old = std::mem::replace(&mut table, vec![None; size]);
            for k in old.into_iter().flatten() {
                insert_clean(&mut table, k);
            }
        }
    }
    table.into_iter().flatten().collect()
}

/// Preserve a curated person, otherwise keep the larger person.
fn merge_pair(
    s: &mut Session,
    id_a: i64,
    id_b: i64,
    protect_curated: bool,
) -> Result<Option<i64>, TaskError> {
    if id_a == id_b {
        return Ok(None);
    }
    Ok(s.tx(move |c| {
        Box::pin(async move {
            let pair = repo::merge_priority(&mut *c, id_a, id_b).await?;
            let &[(a, curated_a, count_a), (b, curated_b, count_b)] = pair.as_slice() else {
                return Ok(None);
            };
            let prefer_b = if !protect_curated {
                count_b > count_a
            } else if curated_a && curated_b {
                return Ok(None);
            } else {
                (curated_b, count_b) > (curated_a, count_a)
            };
            let (keep, drop) = if prefer_b { (b, a) } else { (a, b) };
            Ok(persons::merge_person_into(&mut *c, drop, keep)
                .await?
                .then_some(keep))
        })
    })?)
}

/// Older scans stored original-pixel boxes. A repeat detection can be in
/// working-image pixels instead. Only actual co-appearances veto a merge.
fn same_detection(a: Option<&str>, b: Option<&str>, size: Option<i64>, threshold: f64) -> bool {
    let (Some(a), Some(b)) = (stored_bbox_to_xyxy(a), stored_bbox_to_xyxy(b)) else {
        return false;
    };
    if iou(&a, &b) > threshold {
        return true;
    }
    let limit = i64::from(omoide_media::frames::PROCESSING_MAX_DIM);
    let Some(size) = size.filter(|&n| n > limit) else {
        return false;
    };
    let scale =
        |bbox: [i64; 4]| bbox.map(|n| (n as f64 * limit as f64 / size as f64).round() as i64);
    iou(&scale(a), &b) > threshold || iou(&a, &scale(b)) > threshold
}

#[derive(Default)]
struct MergeEvidence {
    sum: Vec<f32>,
    media: HashSet<i64>,
}

impl MergeEvidence {
    fn add(&mut self, vector: &[f32]) {
        if self.sum.is_empty() {
            self.sum.resize(vector.len(), 0.0);
        }
        for (s, x) in self.sum.iter_mut().zip(vector) {
            *s += x;
        }
    }

    fn load(
        s: &mut Session,
        fr: &FaceRecognitionSettings,
    ) -> Result<HashMap<i64, Self>, TaskError> {
        let seed = reference_filter(fr);
        let rows = s.run(move |c| Box::pin(repo::merge_evidence(c, seed)))?;
        let mut people = HashMap::<i64, Self>::new();
        for (id, media, blob) in rows {
            if let Some(v) = persons::unit_vector(&blob) {
                let person = people.entry(id).or_default();
                person.add(&v);
                person.media.insert(media);
            }
        }
        // Multiple frames of one video aren't independent confirmation.
        people.retain(|_, person| person.media.len() >= fr.person_min_media_count.max(2) as usize);
        Ok(people)
    }

    fn agrees(&self, other: &Self, threshold: f64) -> bool {
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let norm = (dot(&self.sum, &self.sum) * dot(&other.sum, &other.sum)).sqrt();
        norm > 0.0 && dot(&self.sum, &other.sum) >= threshold as f32 * norm
    }
}

/// Similarity (percentage points) below the threshold that still runs the
/// exact k-NN query. The pre-check works in `f64` on the stored `f32`
/// centroids; sqlite-vec's `f32` distances and the two-decimal rounding of
/// [`distance_to_similarity`] stay far inside this margin.
const MERGE_PRECHECK_MARGIN: f64 = 0.5;

/// The `person_embeddings` rows held in memory for one merge pass (F135,
/// L5). sqlite-vec scans every centroid for each k-NN query (about 13 ms
/// per candidate at 2,000 persons), while most candidates have no other
/// centroid anywhere near the threshold. [`Self::may_reach`] rules those
/// out; everyone else still gets the exact query, so merge decisions are
/// unchanged. Rows are re-read after every rebuild and merge this pass
/// makes; changes made elsewhere during the pass are not seen, as with any
/// concurrent edit.
struct CentroidCache {
    ids: Vec<Option<i64>>,
    rows: Vec<Vec<f32>>,
}

impl CentroidCache {
    fn load(s: &mut Session) -> Result<CentroidCache, TaskError> {
        let stored = s.run(|c| Box::pin(repo::person_centroids(c)))?;
        let mut cache = CentroidCache {
            ids: Vec::with_capacity(stored.len()),
            rows: Vec::with_capacity(stored.len()),
        };
        for (id, blob) in stored {
            cache.push(id, &blob);
        }
        Ok(cache)
    }

    fn push(&mut self, id: Option<i64>, blob: &[u8]) {
        let (chunks, _) = blob.as_chunks::<4>();
        self.ids.push(id);
        self.rows
            .push(chunks.iter().map(|b| f32::from_le_bytes(*b)).collect());
    }

    fn contains(&self, id: i64) -> bool {
        self.ids.contains(&Some(id))
    }

    fn remove(&mut self, id: i64) {
        let mut i = 0;
        while i < self.ids.len() {
            if self.ids[i] == Some(id) {
                self.ids.swap_remove(i);
                self.rows.swap_remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn reload(&mut self, s: &mut Session, id: i64) -> Result<(), TaskError> {
        self.remove(id);
        for blob in s.run(move |c| Box::pin(repo::person_centroid_rows(c, id)))? {
            self.push(Some(id), &blob);
        }
        Ok(())
    }

    /// Whether any other person's centroid could reach `threshold` from
    /// one of `id`'s: also true for mismatched lengths and non-finite
    /// values, which only the exact query can judge.
    fn may_reach(&self, id: i64, threshold: f64) -> bool {
        let floor = threshold - MERGE_PRECHECK_MARGIN;
        // Similarity is clamped at 0, so any pair reaches a threshold ≤ 0.
        if floor <= 0.0 {
            return true;
        }
        let own = self
            .ids
            .iter()
            .zip(&self.rows)
            .filter(|(o, _)| **o == Some(id));
        for (_, a) in own {
            for (other, b) in self.ids.iter().zip(&self.rows) {
                if other.is_none() || *other == Some(id) {
                    continue;
                }
                if a.len() != b.len() {
                    return true;
                }
                let d2: f64 = a
                    .iter()
                    .zip(b)
                    .map(|(x, y)| {
                        let d = f64::from(*x) - f64::from(*y);
                        d * d
                    })
                    .sum();
                let similarity = (1.0 - d2 / 2.0) * 100.0;
                if !similarity.is_finite() || similarity >= floor {
                    return true;
                }
            }
        }
        false
    }
}

/// Check all independently supported identities, requeuing the survivor
/// after each merge. Only Python replays limit the queue to new people.
fn merge_similar_persons(
    s: &mut Session,
    fr: &FaceRecognitionSettings,
    task_id: &str,
    reference_candidates: Option<&[i64]>,
) -> Result<usize, TaskError> {
    let threshold = fr.person_merge_percent_similarity as f64;
    let search_k = fr.person_merge_search_k.max(1);
    set_task_progress(task_id, None, Some("merging_similar_persons"));
    if is_task_cancelled(s, task_id) {
        return Ok(0);
    }
    let (mut queue, mut evidence): (VecDeque<i64>, _) = if let Some(ids) = reference_candidates {
        (py_int_set_order(ids.iter().copied()).into(), None)
    } else {
        let people = MergeEvidence::load(s, fr)?;
        let mut ids: Vec<_> = people.keys().copied().collect();
        ids.sort_unstable();
        (ids.into(), Some(people))
    };
    let support_threshold = matching_threshold(fr.existing_person_cosine_threshold, threshold);
    tracing::info!("Checking {} people for duplicate clusters", queue.len());
    let mut total_merged = 0usize;
    if queue.is_empty() {
        return Ok(0);
    }
    let started = Instant::now();
    let mut centroids = CentroidCache::load(s)?;
    let mut processed = 0usize;
    let progress = |processed: usize, pending: usize, merged: usize| {
        let elapsed = started.elapsed().as_secs_f64();
        let rate = processed as f64 / elapsed.max(0.1);
        let total = processed + pending;
        let mut extras = serde_json::Map::new();
        extras.insert("merge_processed".into(), processed.into());
        extras.insert("merge_total".into(), total.into());
        extras.insert("merge_pending".into(), pending.into());
        set_task_progress_extras(
            task_id,
            Some(&format!(
                "queued: {pending} (merged {merged}, {rate:.1}/s, {elapsed:.0}s)"
            )),
            Some("merging_similar_persons"),
            extras,
        );
    };
    progress(processed, queue.len(), total_merged);
    while let Some(person_id) = queue.pop_front() {
        processed += 1;
        progress(processed, queue.len(), total_merged);
        if is_task_cancelled(s, task_id) {
            return Ok(total_merged);
        }
        if evidence
            .as_ref()
            .is_some_and(|e| !e.contains_key(&person_id))
            || !s.run(move |c| Box::pin(repo::person_exists(c, person_id)))?
        {
            continue;
        }
        let rows = if !centroids.contains(person_id) {
            let rows = s.tx(move |c| {
                Box::pin(async move {
                    persons::rebuild_person_embedding(&mut *c, person_id).await?;
                    if repo::has_person_embedding(&mut *c, person_id).await? {
                        repo::nearest_persons(c, person_id, search_k).await
                    } else {
                        Ok(Vec::new())
                    }
                })
            })?;
            centroids.reload(s, person_id)?;
            rows
        } else if centroids.may_reach(person_id, threshold) {
            s.run(move |c| Box::pin(repo::nearest_persons(c, person_id, search_k)))?
        } else {
            Vec::new()
        };
        let mut merged = false;
        for (candidate, distance) in rows {
            let Some(candidate) = candidate else { continue };
            if distance_to_similarity(distance) < threshold {
                continue;
            }
            if let Some(e) = &evidence {
                let Some(other) = e.get(&candidate) else {
                    continue;
                };
                let own = &e[&person_id];
                if !own.agrees(other, support_threshold) {
                    continue;
                }
                let shared: Vec<_> = own.media.intersection(&other.media).copied().collect();
                if !shared.is_empty() {
                    let seed = reference_filter(fr);
                    let pairs = s.run(move |c| {
                        Box::pin(async move {
                            repo::shared_frame_boxes(c, person_id, candidate, &shared, seed).await
                        })
                    })?;
                    if pairs.iter().any(|(a, b, size)| {
                        !same_detection(
                            a.as_deref(),
                            b.as_deref(),
                            *size,
                            fr.rerun_face_iou_dedupe_threshold,
                        )
                    }) {
                        continue;
                    }
                }
            }
            if let Some(keep) = merge_pair(s, person_id, candidate, evidence.is_some())? {
                let dropped = if keep == person_id {
                    candidate
                } else {
                    person_id
                };
                centroids.remove(dropped);
                centroids.reload(s, keep)?;
                if let Some(e) = &mut evidence {
                    let removed = e.remove(&dropped).unwrap();
                    let retained = e.get_mut(&keep).unwrap();
                    retained.add(&removed.sum);
                    retained.media.extend(removed.media);
                }
                total_merged += 1;
                queue.push_front(keep);
                progress(processed, queue.len(), total_merged);
                merged = true;
                break;
            }
        }
        if !merged {
            progress(processed, queue.len(), total_merged);
        }
    }
    if total_merged > 0 {
        tracing::info!("Merged {total_merged} similar person clusters");
    }
    Ok(total_merged)
}

/// Prototype rows: one person id per row of the `rows × dim` matrix.
#[derive(Debug, Default, Clone)]
pub struct Prototypes {
    pub person_ids: Vec<i64>,
    pub matrix: Vec<f32>,
    pub dim: usize,
}

/// `_load_person_prototype_matrix`: up to 64 unit embeddings per person
/// (only the Python reference falls back to low-quality faces),
/// reduced to `min(person_matching_max_prototypes, max(1, n // 4))`
/// prototypes.
fn load_prototypes(
    s: &mut Session,
    fr: &FaceRecognitionSettings,
    algorithm: ClusterAlgorithm,
) -> Result<Prototypes, TaskError> {
    let seed = algorithm.seed(fr);
    let rows = s.run(move |c| Box::pin(repo::assigned_face_embeddings(c, seed)))?;
    let mut quality: IndexMap<i64, Vec<Vec<f32>>> = IndexMap::new();
    let mut fallback: IndexMap<i64, Vec<Vec<f32>>> = IndexMap::new();
    for (person_id, blob, is_quality) in rows {
        let target = if is_quality {
            &mut quality
        } else if algorithm == ClusterAlgorithm::Hdbscan {
            continue;
        } else {
            &mut fallback
        };
        let vecs = target.entry(person_id).or_default();
        if vecs.len() >= PROTOTYPE_CAP_PER_PERSON {
            continue;
        }
        let Some(v) = vector_from_stored(StoredVector::Blob(&blob)) else {
            continue;
        };
        if v.is_empty() || !v.iter().all(|x| x.is_finite()) || v.iter().all(|x| *x == 0.0) {
            continue;
        }
        if let Some(unit) = persons::unit_vector(&blob) {
            vecs.push(unit);
        }
    }
    let mut grouped = fallback;
    for (pid, vecs) in quality {
        if !vecs.is_empty() {
            grouped.insert(pid, vecs);
        }
    }
    let max_prototypes = fr.person_matching_max_prototypes.max(1) as usize;
    let mut out = Prototypes::default();
    for (pid, vecs) in grouped {
        let Some(first) = vecs.first() else { continue };
        let d = first.len();
        let flat: Vec<f32> = vecs
            .iter()
            .filter(|v| v.len() == d)
            .flatten()
            .copied()
            .collect();
        let n = flat.len() / d;
        let protos = compute_person_prototypes(&flat, d, prototype_count(n, max_prototypes));
        if out.dim == 0 {
            out.dim = d;
        }
        for row in protos.chunks(d) {
            out.person_ids.push(pid);
            out.matrix.extend_from_slice(row);
        }
    }
    Ok(out)
}

/// `_match_unassigned_to_existing`: assigns faces whose (video-track
/// pooled) embedding matches a person's prototype; returns the faces left
/// unassigned and whether the task was cancelled meanwhile.
///
/// Fix F121: the matched persons' `appearance_count` is recalculated
/// (Python leaves it at the clustering count).
fn match_unassigned_to_existing(
    s: &mut Session,
    fr: &FaceRecognitionSettings,
    task_id: &str,
    batch: &FaceBatch,
    protos: &Prototypes,
    algorithm: ClusterAlgorithm,
) -> Result<(Vec<i64>, bool), TaskError> {
    if batch.ids.is_empty() {
        return Ok((Vec::new(), false));
    }
    if protos.person_ids.is_empty() {
        tracing::info!("No existing persons found, skipping to clustering!");
        return Ok((batch.ids.clone(), false));
    }
    if batch.dim != protos.dim {
        tracing::warn!(
            "Skipping single-face match due to embedding dim mismatch (faces={} persons={})",
            batch.dim,
            protos.dim
        );
        return Ok((batch.ids.clone(), false));
    }
    let ids = batch.ids.clone();
    let frames = s.run(move |c| Box::pin(async move { repo::video_frames(c, &ids).await }))?;
    let position: std::collections::HashMap<i64, usize> = batch
        .ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, i))
        .collect();
    let seed = algorithm.seed(fr);
    let weak = |i: usize| {
        let (score, frontality) = batch.quality[i];
        algorithm == ClusterAlgorithm::Hdbscan
            && (score.is_some_and(|s| s < seed.min_det_score)
                || frontality.is_some_and(|f| f < seed.min_frontality))
    };
    // A side view must pass on its own. Don't let a pooled video track
    // supply the missing evidence or contaminate another frame's match.
    let mut videos: IndexMap<i64, Vec<(usize, f64)>> = IndexMap::new();
    for (face_id, media_id, ts) in frames {
        if let Some(&p) = position.get(&face_id)
            && !weak(p)
        {
            videos.entry(media_id).or_default().push((p, ts));
        }
    }
    let videos: Vec<Vec<(usize, f64)>> = videos.into_values().collect();
    let pooled = pool_video_tracks(&batch.embeddings, batch.dim, &videos);
    let threshold = matching_threshold(
        fr.existing_person_cosine_threshold,
        fr.person_merge_percent_similarity as f64,
    );
    let weak_threshold = threshold.max(fr.person_merge_percent_similarity as f64 / 100.0);
    let d = batch.dim;
    let total = batch.ids.len();
    let mut unassigned = Vec::new();
    let mut assignments: IndexMap<i64, i64> = IndexMap::new();
    let mut cancelled = false;
    tracing::info!("Attempting to match {total} faces to existing persons...");
    for start in (0..total).step_by(MATCH_CHUNK) {
        let end = (start + MATCH_CHUNK).min(total);
        let chunk_number = start / MATCH_CHUNK + 1;
        if (start == 0 || chunk_number.is_multiple_of(MATCH_CANCEL_CHECK_EVERY))
            && is_task_cancelled(s, task_id)
        {
            tracing::info!(
                "Task {task_id} cancelled during matching; stopping at {start}/{total} faces."
            );
            unassigned.extend_from_slice(&batch.ids[start..]);
            cancelled = true;
            break;
        }
        let matched = match_chunk_with_thresholds(
            &pooled[start * d..end * d],
            d,
            &protos.person_ids,
            &protos.matrix,
            |i| {
                if weak(start + i) {
                    weak_threshold
                } else {
                    threshold
                }
            },
            fr.existing_person_min_cosine_margin,
        );
        for (face_id, person) in batch.ids[start..end].iter().zip(matched) {
            match person {
                Some(p) => {
                    assignments.insert(*face_id, p);
                }
                None => unassigned.push(*face_id),
            }
        }
        if start == 0 || (start / MATCH_CHUNK).is_multiple_of(8) {
            set_task_progress(
                task_id,
                Some(&format!("Matching face {end}/{total} in current batch")),
                Some("matching_known_persons"),
            );
        }
    }
    if !assignments.is_empty() {
        let count = assignments.len();
        let mut by_person: IndexMap<i64, Vec<i64>> = IndexMap::new();
        for (face, person) in assignments {
            by_person.entry(person).or_default().push(face);
        }
        let by_person: Vec<(i64, Vec<i64>)> = by_person.into_iter().collect();
        s.tx(move |c| {
            Box::pin(async move {
                repo::bulk_assign(&mut *c, &by_person).await?;
                let ids: Vec<i64> = by_person.iter().map(|(p, _)| *p).collect();
                persons::recalculate_appearance_counts(&mut *c, &ids).await?;
                persons::rebuild_person_embeddings(&mut *c, &ids).await
            })
        })?;
        tracing::info!("Matched {count} faces to existing persons.");
    }
    if cancelled {
        tracing::info!("Matching was cancelled; leaving remaining faces unassigned.");
    }
    Ok((unassigned, cancelled))
}

/// `match_remaining_single_faces`: every unassigned face (any quality) is
/// matched against the prototypes loaded once. Its work is added to the
/// seed phase's counters. Returns (matched, scanned, cancelled).
fn match_remaining_single_faces(
    s: &mut Session,
    fr: &FaceRecognitionSettings,
    task_id: &str,
    batch_size: i64,
    algorithm: ClusterAlgorithm,
) -> Result<(usize, usize, bool), TaskError> {
    set_task_progress(
        task_id,
        Some("starting leftover single-face pass"),
        Some("matching_known_persons"),
    );
    let protos = load_prototypes(s, fr, algorithm)?;
    let remaining = s.run(|c| Box::pin(repo::count_unassigned(c, None)))?;
    add_total(s, task_id, remaining)?;
    let (mut scanned_total, mut matched_total) = (0usize, 0usize);
    let mut last_id = 0;
    let mut cancelled = false;
    loop {
        let batch = fetch_faces(s, last_id, batch_size, None)?;
        let Some(last) = batch.last_scanned_id else {
            break;
        };
        last_id = last;
        let (still, stopped) =
            match_unassigned_to_existing(s, fr, task_id, &batch, &protos, algorithm)?;
        cancelled = stopped || is_task_cancelled(s, task_id);
        let scanned = batch.scanned;
        scanned_total += scanned;
        matched_total += batch.ids.len() - still.len();
        set_task_progress(
            task_id,
            Some(&format!(
                "leftover pass scanned={scanned_total} matched={matched_total}"
            )),
            Some("matching_known_persons"),
        );
        add_processed(s, task_id, scanned)?;
        if cancelled {
            tracing::info!("Task {task_id} cancelled during leftover matching; stopping pass.");
            break;
        }
        if (scanned as i64) < batch_size {
            break;
        }
    }
    Ok((matched_total, scanned_total, cancelled))
}

/// `rebuild_person_relationships`.
pub fn rebuild_person_relationships(s: &mut Session) -> Result<usize, TaskError> {
    tracing::info!("Rebuilding person relationship graph...");
    let now = omoide_db::repo::utc_now();
    let edges =
        s.tx(move |c| Box::pin(async move { repo::rebuild_relationships(c, &now).await }))?;
    tracing::info!("Stored {edges} person relationship edges.");
    Ok(edges)
}

fn finalize_cancelled(s: &mut Session, task_id: &str) -> Result<(), TaskError> {
    let id = task_id.to_string();
    s.run(move |c| {
        Box::pin(async move {
            sqlx::query("UPDATE processingtask SET finished_at = ? WHERE id = ? AND status = ? AND finished_at IS NULL")
                .bind(omoide_db::repo::utc_now())
                .bind(&id)
                .bind(status::CANCELLED)
                .execute(c)
                .await
                .map(|_| ())
        })
    })?;
    clear_task_progress(task_id);
    Ok(())
}

/// `run_person_clustering(task_id)`.
///
/// Python also has a path that clusters a batch in chunks of
/// `cluster_batch_size`; batches never exceed that size, so it cannot run
/// (F120) and is not ported.
pub fn run_person_clustering(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
) -> Result<(), TaskError> {
    run_person_clustering_with(s, ctx, task_id, ClusterAlgorithm::Hdbscan)
}

/// [`run_person_clustering`] with another [`ClusterAlgorithm`] (parity tests).
pub fn run_person_clustering_with(
    s: &mut Session,
    ctx: &Context,
    task_id: &str,
    algorithm: ClusterAlgorithm,
) -> Result<(), TaskError> {
    let fr = &ctx.settings.face_recognition;
    let seed = algorithm.seed(fr);
    let id = task_id.to_string();
    let total = s.run(move |c| {
        Box::pin(async move {
            if !tasks::start(&mut *c, &id, false).await? {
                return Ok(None);
            }
            let total = repo::count_unassigned(&mut *c, Some(seed)).await?;
            tasks::set_total(c, &id, total).await?;
            Ok(Some(total))
        })
    })?;
    let Some(total) = total else {
        return Ok(());
    };
    tracing::info!(
        "Got {total} faces to cluster! batch_size={}",
        fr.cluster_batch_size
    );

    let Some(lock) = heavy_writer("cluster_persons", || is_task_cancelled(s, task_id)) else {
        let id = task_id.to_string();
        s.run(move |c| Box::pin(async move { tasks::finish(c, &id, status::CANCELLED).await }))?;
        clear_task_progress(task_id);
        return Ok(());
    };
    set_task_progress(task_id, Some("starting"), Some("clustering_batches"));
    let batch_size = fr.cluster_batch_size;
    let min_faces_required = fr.person_min_face_count.max(2);
    let mut last_id = 0;
    let mut batch_index = 0;
    let mut new_persons: Vec<i64> = Vec::new();
    loop {
        if is_task_cancelled(s, task_id) {
            return finalize_cancelled(s, task_id);
        }
        tracing::info!("--- Starting new Clustering Batch ---");
        let batch = fetch_faces(s, last_id, batch_size, Some(seed))?;
        let Some(last) = batch.last_scanned_id else {
            break;
        };
        last_id = last;
        let n = batch.ids.len();
        tracing::info!("Processing batch of {n} faces...");
        batch_index += 1;
        let started = Instant::now();
        set_task_progress(
            task_id,
            Some(&format!(
                "batch {batch_index} ({n} faces, last_id {last_id})"
            )),
            Some("clustering_batch"),
        );
        if n as i64 >= min_faces_required {
            tracing::info!("Batch {batch_index}: running on {n} unassigned faces");
            let cluster_started = Instant::now();
            let labels = cluster_labels(fr, algorithm, &batch)?;
            let (clusters, noise) = summarize_labels(&labels);
            tracing::info!(
                "Batch {batch_index}: done in {:.1}s (clusters={clusters} noise={noise:.2})",
                cluster_started.elapsed().as_secs_f64()
            );
            let created = assign_faces_to_clusters(s, fr, task_id, &batch, &labels)?;
            tracing::info!(
                "Cluster batch produced {} new persons out of {clusters} candidate clusters",
                created.len()
            );
            set_task_progress(
                task_id,
                Some(&format!(
                    "batch {batch_index} created {} persons",
                    created.len()
                )),
                Some("clustering_unassigned"),
            );
            new_persons.extend(created);
        } else {
            tracing::info!(
                "Batch {batch_index}: only {n} unassigned faces (< min {}). Skipping clustering.",
                fr.person_min_face_count
            );
            set_task_progress(
                task_id,
                Some(&format!("batch {batch_index} skipped (only {n} faces)")),
                Some("clustering_unassigned"),
            );
        }
        add_processed(s, task_id, batch.scanned)?;
        tracing::info!(
            "Finished batch {batch_index} in {:.1}s",
            started.elapsed().as_secs_f64()
        );
        if (batch.scanned as i64) < batch_size {
            break;
        }
        set_task_progress(
            task_id,
            Some(&format!("waiting for next batch after id {last_id}")),
            Some("clustering_batches"),
        );
    }
    // Resolve old splits before loading prototypes so two copies of one
    // person don't compete for the same face in the runner-up margin test.
    let reference_candidates =
        (algorithm != ClusterAlgorithm::Hdbscan).then_some(new_persons.as_slice());
    merge_similar_persons(s, fr, task_id, reference_candidates)?;
    if is_task_cancelled(s, task_id) {
        tracing::info!("Clustering task {task_id} cancelled before leftover matching.");
        return finalize_cancelled(s, task_id);
    }
    tracing::info!("Starting leftover single-face match pass after clustering");
    let (matched, scanned, cancelled) =
        match_remaining_single_faces(s, fr, task_id, batch_size, algorithm)?;
    tracing::info!("Leftover single-face pass finished: scanned={scanned} matched={matched}");
    if cancelled || is_task_cancelled(s, task_id) {
        tracing::info!("Clustering task {task_id} cancelled during matching phase.");
        return finalize_cancelled(s, task_id);
    }
    if algorithm == ClusterAlgorithm::Hdbscan && matched > 0 {
        // Leftover matching rebuilt centroids, possibly crossing the threshold.
        merge_similar_persons(s, fr, task_id, None)?;
        if is_task_cancelled(s, task_id) {
            return finalize_cancelled(s, task_id);
        }
    }
    set_task_progress(task_id, None, Some("rebuilding_relationships"));
    rebuild_person_relationships(s)?;
    let id = task_id.to_string();
    s.run(move |c| Box::pin(async move { tasks::finish(c, &id, status::COMPLETED).await }))?;
    tracing::info!("FINISHED CLUSTERING!");
    clear_task_progress(task_id);
    drop(lock);
    Ok(())
}

/// The chain's `cluster_persons` step ([`crate::pipeline::Followups`]): a
/// crash marks the task failed.
pub fn cluster_persons(s: &mut Session, ctx: &Context, task_id: &str) {
    if let Err(e) = run_person_clustering(s, ctx, task_id) {
        mark_crashed(s, task_id, &e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_requires_support_from_other_faces_in_original_space() {
        let batch = FaceBatch {
            ids: vec![1, 2, 3, 4, 5],
            embeddings: vec![1., 0., 1., 0., 0., 1., 1., 0., 0., 1.],
            dim: 2,
            ..FaceBatch::default()
        };
        let mut labels = [0, 0, 0, 1, 1];
        trim_unsupported_members(&batch, &mut labels, 1.04);
        assert_eq!(labels, [0, 0, -1, -1, -1]);
    }

    /// The pre-check passes anything the exact query could merge: pairs
    /// within the margin below the threshold, non-finite values, length
    /// mismatches and thresholds at or below the margin.
    #[test]
    fn merge_precheck_keeps_everything_near_the_threshold() {
        let unit = |angle: f64| vec![angle.cos() as f32, angle.sin() as f32];
        // Unit vectors at angle t: similarity = cos(t) · 100.
        let at = |percent: f64| unit((percent / 100.0).acos());
        let cache = |other: Vec<f32>| CentroidCache {
            ids: vec![Some(1), Some(2), None],
            rows: vec![unit(0.0), other, unit(0.0)],
        };
        assert!(cache(at(80.0)).may_reach(1, 80.0));
        assert!(cache(at(79.6)).may_reach(1, 80.0));
        assert!(!cache(at(79.4)).may_reach(1, 80.0));
        assert!(!cache(at(10.0)).may_reach(1, 80.0));
        assert!(cache(at(10.0)).may_reach(1, 0.4));
        assert!(cache(vec![f32::NAN, 0.0]).may_reach(1, 80.0));
        assert!(cache(vec![1.0]).may_reach(1, 80.0));
        // Only rows of other persons count; the unnamed row never merges.
        assert!(!cache(at(10.0)).may_reach(2, 80.0));
        let mut c = cache(at(90.0));
        c.remove(2);
        assert!(!c.contains(2) && !c.may_reach(1, 80.0));
    }

    #[test]
    fn set_order_of_small_ints_is_sorted() {
        assert_eq!(py_int_set_order([5, 3, 6, 1]), vec![1, 3, 5, 6]);
        assert_eq!(py_int_set_order([3, 3, 2]), vec![2, 3]);
    }

    #[test]
    fn set_order_wraps_large_ints() {
        // python -c "print(list({x for x in [100, 7, 64, 200, 8]}))"
        assert_eq!(
            py_int_set_order([100, 7, 64, 200, 8]),
            vec![64, 100, 7, 8, 200]
        );
    }
}
