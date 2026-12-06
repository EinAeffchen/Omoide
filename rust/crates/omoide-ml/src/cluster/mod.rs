//! Face clustering (`app/tasks/clustering_algorithms.py`, PLAN.md §5.6):
//! the HDBSCAN path with PCA and relaxation attempts (server/Docker), Chinese
//! Whispers with the purity pass (desktop build), person prototypes and the
//! scoring core of matching faces to known persons.

pub mod cw;
pub mod hdbscan;
pub mod pca;
pub mod prototypes;
pub mod rng;

pub use cw::{CwSettings, chinese_whispers, trim_clusters_by_centroid_similarity};
pub use hdbscan::{Hdbscan, HdbscanResult, SelectionMethod};

/// The `settings.face_recognition` values `_cluster_embeddings_hdbscan` reads.
#[derive(Debug, Clone)]
pub struct HdbscanSettings {
    pub person_min_face_count: i64,
    pub min_cluster_size: i64,
    pub min_samples: i64,
    pub cluster_selection_method: String,
    pub cluster_selection_epsilon: f64,
    pub min_membership_probability: f64,
}

/// One HDBSCAN run of `_cluster_embeddings_hdbscan`, for diagnostics and
/// parity checks.
#[derive(Debug, Clone)]
pub struct Attempt {
    pub min_cluster_size: usize,
    pub min_samples: usize,
    /// Raw `fit_predict` labels (before the membership demotion).
    pub result: HdbscanResult,
    pub score: f64,
}

/// L2-normalized rows (`norms == 0` → 1), in float32 like numpy on the
/// float32 embeddings.
pub fn normalize_rows(embeddings: &[f32], dim: usize) -> Vec<f32> {
    let mut out = embeddings.to_vec();
    for row in out.chunks_mut(dim) {
        // np.linalg.norm(axis=1): float32 squares, pairwise sum, sqrt.
        let squares: Vec<f32> = row.iter().map(|v| v * v).collect();
        let norm = crate::cv::np_pairwise_sum_f32(&squares).sqrt();
        let norm = if norm == 0.0 { 1.0 } else { norm };
        for v in row {
            *v /= norm;
        }
    }
    out
}

/// The HDBSCAN input: normalized rows, `PCA(min(64, n, dim),
/// random_state=42)` when `dim` is larger, as float64.
pub fn hdbscan_input(embeddings: &[f32], n: usize, dim: usize) -> (Vec<f64>, usize) {
    let normed = normalize_rows(embeddings, dim);
    let k = 64.min(n).min(dim);
    if dim > k {
        (pca::sklearn_pca(&normed, n, dim, k, 42), k)
    } else {
        (normed.iter().map(|v| f64::from(*v)).collect(), dim)
    }
}

/// `_cluster_embeddings_hdbscan(embeddings)` with explicit settings: labels
/// (noise -1) and the attempts that ran.
pub fn cluster_embeddings_hdbscan(
    embeddings: &[f32],
    n: usize,
    dim: usize,
    settings: &HdbscanSettings,
) -> Result<(Vec<i64>, Vec<Attempt>), crate::MlError> {
    if n == 0 {
        return Ok((Vec::new(), Vec::new()));
    }
    let method = SelectionMethod::parse(&settings.cluster_selection_method).ok_or_else(|| {
        crate::MlError::Model(format!(
            "Invalid Cluster Selection Method: {}",
            settings.cluster_selection_method
        ))
    })?;
    let (data, reduced_dim) = hdbscan_input(embeddings, n, dim);
    Ok(run_attempts(&data, n, reduced_dim, settings, method))
}

/// The attempt loop on prepared HDBSCAN input.
pub fn run_attempts(
    data: &[f64],
    n: usize,
    dim: usize,
    settings: &HdbscanSettings,
    method: SelectionMethod,
) -> (Vec<i64>, Vec<Attempt>) {
    let min_faces = settings.person_min_face_count.max(2);
    let count = n as i64;
    // np.clip(a, lo, hi) = min(max(a, lo), hi)
    let base_mcs = settings.min_cluster_size.max(min_faces).min(count);
    let base_ms = settings.min_samples.max(1).min(count).min(base_mcs);
    let mut attempted = Vec::new();
    let mut attempts = Vec::new();
    let mut best: Option<(f64, Vec<i64>)> = None;
    let (mut mcs, mut ms) = (base_mcs, base_ms);
    for _ in 0..3 {
        if attempted.contains(&(mcs, ms)) {
            break;
        }
        attempted.push((mcs, ms));
        let h = Hdbscan {
            // hdbscan rejects min_cluster_size 1; clipping keeps it >= 2.
            min_cluster_size: mcs.max(2) as usize,
            min_samples: ms.max(1) as usize,
            method,
            epsilon: settings.cluster_selection_epsilon,
        };
        let result = h.fit(data, n, dim);
        let mut labels = result.labels.clone();
        let min_membership = settings.min_membership_probability;
        if min_membership > 0.0 {
            for (l, p) in labels.iter_mut().zip(&result.probabilities) {
                if *l >= 0 && *p < min_membership {
                    *l = -1;
                }
            }
        }
        let (cluster_count, noise_ratio) = summarize_labels(&labels);
        // relative_validity_ always raises (no pandas, F6): fallback score.
        let members: Vec<f64> = labels
            .iter()
            .zip(&result.probabilities)
            .filter(|(l, _)| **l >= 0)
            .map(|(_, p)| *p)
            .collect();
        let score = if members.is_empty() {
            -1.0
        } else {
            np_mean(&members) - noise_ratio
        };
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, labels.clone()));
        }
        attempts.push(Attempt {
            min_cluster_size: h.min_cluster_size,
            min_samples: h.min_samples,
            result,
            score,
        });
        let should_relax = mcs > min_faces
            && (cluster_count == 0
                || (cluster_count <= 1 && noise_ratio > 0.85 && count >= min_faces * 3)
                || noise_ratio >= 0.95);
        if should_relax {
            mcs = (mcs / 2).max(2);
            ms = (ms / 2).max(1);
        } else {
            break;
        }
    }
    let labels = best.map_or_else(|| vec![-1; n], |(_, l)| l);
    (labels, attempts)
}

/// `np.mean` of float64 values (pairwise sum / n).
fn np_mean(values: &[f64]) -> f64 {
    let as_f64: Vec<f64> = values.to_vec();
    crate::cv::np_pairwise_sum_f64(&as_f64) / values.len() as f64
}

/// `group_faces_by_cluster`: per non-noise label (first-seen order), the
/// face ids and row indices.
pub fn group_faces_by_cluster(
    labels: &[i64],
    face_ids: &[i64],
) -> indexmap::IndexMap<i64, (Vec<i64>, Vec<usize>)> {
    let mut groups: indexmap::IndexMap<i64, (Vec<i64>, Vec<usize>)> = indexmap::IndexMap::new();
    for (i, (label, face)) in labels.iter().zip(face_ids).enumerate() {
        if *label == -1 {
            continue;
        }
        let entry = groups.entry(*label).or_default();
        entry.0.push(*face);
        entry.1.push(i);
    }
    groups
}

/// `_summarize_labels`: distinct non-noise labels and the noise share
/// (`(0, 1.0)` for no labels).
pub fn summarize_labels(labels: &[i64]) -> (usize, f64) {
    if labels.is_empty() {
        return (0, 1.0);
    }
    let mut distinct: Vec<i64> = labels.iter().copied().filter(|l| *l >= 0).collect();
    distinct.sort_unstable();
    distinct.dedup();
    let noise = labels.iter().filter(|l| **l == -1).count();
    (distinct.len(), noise as f64 / labels.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize() {
        assert_eq!(summarize_labels(&[]), (0, 1.0));
        assert_eq!(summarize_labels(&[-1, 0, 0, 2, -1]), (2, 0.4));
    }

    #[test]
    fn pca_recovers_the_main_axis() {
        // Points along (1, 1, 0) with small noise in z: one component carries
        // almost all variance.
        let x: Vec<f32> = (0..20)
            .flat_map(|i| {
                let t = i as f32 - 10.0;
                [t, t, if i % 2 == 0 { 0.01 } else { -0.01 }]
            })
            .collect();
        let p = pca::sklearn_pca(&x, 20, 3, 1, 42);
        let spread = p.iter().map(|v| v.abs()).fold(0.0, f64::max);
        assert!((spread - 9.5 * 2f64.sqrt()).abs() < 1e-3, "{spread}");
    }
}
