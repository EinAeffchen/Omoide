//! Person prototypes and matching faces to known persons
//! (`compute_person_prototypes`, the scoring core of
//! `face_matching._match_unassigned_to_existing`, `_pool_video_tracks`).
//! Loading rows and writing assignments is the task layer's job (P3-8).

use crate::cv::np_pairwise_sum_f32;

/// Float32 dot product, accumulated in float64 and rounded once (close to
/// BLAS `sdot`/`sgemm`, which differ from each other in the last bit anyway).
fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum::<f64>() as f32
}

/// `_norm_rows`: `np.linalg.norm(axis=1)` (float32 pairwise), zero → 1.
fn norm_rows(m: &mut [f32], d: usize) {
    for row in m.chunks_mut(d) {
        let sq: Vec<f32> = row.iter().map(|v| v * v).collect();
        let norm = np_pairwise_sum_f32(&sq).sqrt();
        let norm = if norm == 0.0 { 1.0 } else { norm };
        for v in row {
            *v /= norm;
        }
    }
}

/// `vectors[idx].mean(axis=0)` in float32 (rows accumulate in order).
fn mean_rows<'a>(rows: impl Iterator<Item = &'a [f32]>, d: usize) -> Vec<f32> {
    let mut sum = vec![0f32; d];
    let mut count = 0usize;
    for row in rows {
        for (s, v) in sum.iter_mut().zip(row) {
            *s += v;
        }
        count += 1;
    }
    for s in &mut sum {
        *s /= count as f32;
    }
    sum
}

/// `compute_person_prototypes(vectors, k)`: up to `k` unit prototypes
/// (row-major `k' × d`) from L2-normalized float32 rows: the normalized
/// centroid, farthest-point seeding (lowest best similarity, first on
/// ties), then four rounds of spherical k-means (first maximum wins).
pub fn compute_person_prototypes(vectors: &[f32], d: usize, k: usize) -> Vec<f32> {
    let n = vectors.len() / d;
    let row = |i: usize| &vectors[i * d..(i + 1) * d];
    let mut centroid = mean_rows((0..n).map(row), d);
    norm_rows(&mut centroid, d);
    if k <= 1 || n <= 1 {
        return centroid;
    }
    let mut centers: Vec<f32> = centroid;
    for _ in 0..k - 1 {
        let count = centers.len() / d;
        let mut best: Option<(f32, usize)> = None;
        for i in 0..n {
            let best_sim = (0..count)
                .map(|c| dot(row(i), &centers[c * d..(c + 1) * d]))
                .fold(f32::NEG_INFINITY, f32::max);
            if best.is_none_or(|(b, _)| best_sim < b) {
                best = Some((best_sim, i));
            }
        }
        let pick = best.expect("rows").1;
        centers.extend_from_slice(row(pick));
    }
    let count = centers.len() / d;
    for _ in 0..4 {
        let assignment: Vec<usize> = (0..n)
            .map(|i| {
                let mut best = (f32::NEG_INFINITY, 0usize);
                for c in 0..count {
                    let s = dot(row(i), &centers[c * d..(c + 1) * d]);
                    if s > best.0 {
                        best = (s, c);
                    }
                }
                best.1
            })
            .collect();
        for c in 0..count {
            let members: Vec<usize> = (0..n).filter(|&i| assignment[i] == c).collect();
            if !members.is_empty() {
                let mean = mean_rows(members.iter().map(|&i| row(i)), d);
                centers[c * d..(c + 1) * d].copy_from_slice(&mean);
            }
        }
        norm_rows(&mut centers, d);
    }
    centers
}

/// `_load_person_prototype_matrix`'s prototype count for a person with `n`
/// usable faces: `min(max_prototypes, max(1, n // 4))`.
pub fn prototype_count(n: usize, max_prototypes: usize) -> usize {
    max_prototypes.max(1).min((n / 4).max(1))
}

/// The acceptance threshold of `_match_unassigned_to_existing`:
/// `existing_person_cosine_threshold`, or `person_merge_percent_similarity /
/// 100` when that is ≤ 0 or > 1, clipped to `[0, 1]`.
pub fn matching_threshold(existing_person_cosine_threshold: f64, merge_percent: f64) -> f64 {
    let t = if existing_person_cosine_threshold <= 0.0 || existing_person_cosine_threshold > 1.0 {
        merge_percent / 100.0
    } else {
        existing_person_cosine_threshold
    };
    t.clamp(0.0, 1.0)
}

/// Scores one chunk of face embeddings (`n × d` float32) against the
/// prototype matrix (one row per prototype, `person_ids[row]`): the person
/// when the best prototype reaches `threshold` and beats the best prototype
/// of any *other* person by `min_margin`; `None` otherwise (also for zero or
/// non-finite rows). Python only assigns ids > 0.
pub fn match_chunk(
    embeddings: &[f32],
    d: usize,
    person_ids: &[i64],
    matrix: &[f32],
    threshold: f64,
    min_margin: f64,
) -> Vec<Option<i64>> {
    match_chunk_with_thresholds(embeddings, d, person_ids, matrix, |_| threshold, min_margin)
}

/// Same best-person and runner-up test, with a quality-dependent floor.
pub fn match_chunk_with_thresholds(
    embeddings: &[f32],
    d: usize,
    person_ids: &[i64],
    matrix: &[f32],
    threshold: impl Fn(usize) -> f64,
    min_margin: f64,
) -> Vec<Option<i64>> {
    let protos = person_ids.len();
    let min_margin = min_margin.max(0.0) as f32;
    embeddings
        .chunks(d)
        .enumerate()
        .map(|(i, row)| {
            let sq: Vec<f32> = row.iter().map(|v| v * v).collect();
            let norm = np_pairwise_sum_f32(&sq).sqrt();
            if !norm.is_finite() || norm <= 0.0 || protos == 0 {
                return None;
            }
            let unit: Vec<f32> = row.iter().map(|v| v / norm).collect();
            let sims: Vec<f32> = (0..protos)
                .map(|p| dot(&unit, &matrix[p * d..(p + 1) * d]))
                .collect();
            let mut best = 0usize;
            for (p, s) in sims.iter().enumerate() {
                if *s > sims[best] {
                    best = p;
                }
            }
            let best_person = person_ids[best];
            let second = sims
                .iter()
                .zip(person_ids)
                .filter(|(_, pid)| **pid != best_person)
                .map(|(s, _)| *s)
                .fold(f32::NEG_INFINITY, f32::max);
            let second = if second.is_finite() { second } else { -1.0 };
            let accept = sims[best] >= threshold(i) as f32 && (sims[best] - second) >= min_margin;
            (accept && best_person > 0).then_some(best_person)
        })
        .collect()
}

/// `_VIDEO_TRACK_LINK_COSINE`.
pub const VIDEO_TRACK_LINK_COSINE: f64 = 0.5;

/// `_pool_video_tracks`: `videos` lists, per video, `(row index, timestamp)`
/// of its faces in query order. Faces join the most similar track (cosine ≥
/// 0.5 against the track's running sum, no face of the same frame yet);
/// every track with more than one face replaces its members' embeddings by
/// the normalized track sum. Returns the pooled copy.
pub fn pool_video_tracks(embeddings: &[f32], d: usize, videos: &[Vec<(usize, f64)>]) -> Vec<f32> {
    let row = |i: usize| &embeddings[i * d..(i + 1) * d];
    let unit = |i: usize| -> Vec<f32> {
        let sq: Vec<f32> = row(i).iter().map(|v| v * v).collect();
        let norm = np_pairwise_sum_f32(&sq).sqrt();
        if norm > 0.0 {
            row(i).iter().map(|v| v / norm).collect()
        } else {
            vec![0.0; d]
        }
    };
    let vnorm = |v: &[f32]| {
        v.iter()
            .map(|x| f64::from(*x) * f64::from(*x))
            .sum::<f64>()
            .sqrt()
    };
    let mut pooled = embeddings.to_vec();
    for members in videos {
        if members.len() < 2 {
            continue;
        }
        let mut tracks: Vec<(Vec<f32>, Vec<f64>, Vec<usize>)> = Vec::new();
        for &(idx, ts) in members {
            let vec = unit(idx);
            if !vec.iter().any(|v| *v != 0.0) {
                continue;
            }
            let mut best: Option<usize> = None;
            let mut best_sim = VIDEO_TRACK_LINK_COSINE;
            for (t, track) in tracks.iter().enumerate() {
                if track.1.contains(&ts) {
                    continue;
                }
                let sim = f64::from(dot(&vec, &track.0)) / vnorm(&track.0) as f32 as f64;
                if sim >= best_sim {
                    best = Some(t);
                    best_sim = sim;
                }
            }
            match best {
                None => tracks.push((vec, vec![ts], vec![idx])),
                Some(t) => {
                    for (a, b) in tracks[t].0.iter_mut().zip(&vec) {
                        *a += b;
                    }
                    tracks[t].1.push(ts);
                    tracks[t].2.push(idx);
                }
            }
        }
        for (total, _, indices) in tracks {
            if indices.len() > 1 {
                let norm = vnorm(&total) as f32;
                for &i in &indices {
                    for (p, t) in pooled[i * d..(i + 1) * d].iter_mut().zip(&total) {
                        *p = t / norm;
                    }
                }
            }
        }
    }
    pooled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_rules() {
        assert_eq!(matching_threshold(0.62, 75.0), 0.62);
        assert_eq!(matching_threshold(0.0, 75.0), 0.75);
        assert_eq!(matching_threshold(1.5, 120.0), 1.0);
        assert_eq!(prototype_count(3, 3), 1);
        assert_eq!(prototype_count(9, 3), 2);
        assert_eq!(prototype_count(40, 3), 3);
        // Two persons, person 7 with two prototypes.
        let matrix = [1.0, 0.0, 0.8, 0.6, 0.0, 1.0];
        let ids = [7, 7, 9];
        let faces = [0.9, 0.1, 0.6, 0.8, 0.0, 0.0];
        let got = match_chunk(&faces, 2, &ids, &matrix, 0.62, 0.05);
        // face 0: best 7 (0.994), other person 0.110 -> accept;
        // face 1: best 9 at 0.8 vs 7's 0.96 -> 7 wins (0.96), margin vs 9
        // (0.8) = 0.16 -> accept; face 2: zero vector -> None.
        assert_eq!(got, vec![Some(7), Some(7), None]);
    }

    #[test]
    fn video_tracks_pool_same_person_not_same_frame() {
        // Video with three faces: 0 and 1 similar (different frames), 2 in
        // frame 1.0 like face 1 and dissimilar -> its own track.
        let e = [1.0f32, 0.0, 0.8, 0.6, 0.0, 1.0];
        let pooled = pool_video_tracks(&e, 2, &[vec![(0, 0.0), (1, 1.0), (2, 1.0)]]);
        let s = (1.8f32 * 1.8 + 0.6 * 0.6).sqrt();
        assert!((pooled[0] - 1.8 / s).abs() < 1e-6 && (pooled[1] - 0.6 / s).abs() < 1e-6);
        assert_eq!(&pooled[0..2], &pooled[2..4]);
        assert_eq!(&pooled[4..6], &[0.0, 1.0]);
    }

    #[test]
    fn prototypes_shape() {
        let v: Vec<f32> = [[1.0f32, 0.0], [0.99, 0.141], [0.0, 1.0], [0.141, 0.99]]
            .iter()
            .flatten()
            .copied()
            .collect();
        let p = compute_person_prototypes(&v, 2, 2);
        assert_eq!(p.len(), 4);
        // One prototype per pose mode.
        assert!(p[0] > 0.9 || p[2] > 0.9);
        assert!(p[1] > 0.9 || p[3] > 0.9);
    }
}
