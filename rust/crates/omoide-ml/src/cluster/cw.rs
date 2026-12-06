//! Chinese Whispers (`_cluster_embeddings_chinese_whispers`), the clustering
//! of the desktop build, and the centroid purity pass
//! (`_trim_clusters_by_centroid_similarity`).
//!
//! Replicated: sklearn's brute cosine k-NN (`n_neighbors = k + 1`, the first
//! hit dropped as "self"), networkx adjacency order (first insertion of an
//! edge decides its position; re-adding updates the weight), float32
//! similarities compared against the float32 threshold (numpy 2 casts the
//! Python float), `default_rng(42)` shuffles (exact PCG64), float32 label
//! sums and Python's first-maximum rule. Not replicated: tie order inside the
//! k-NN sort and the final label numbering (CPython `set` order); labels are
//! numbered in ascending order of the winning node id.

use nalgebra::DMatrix;

use super::rng::Pcg64;
use crate::cv::np_pairwise_sum_f32;

/// The `settings.face_recognition` values Chinese Whispers reads.
#[derive(Debug, Clone, Copy)]
pub struct CwSettings {
    pub k_neighbors: usize,
    pub threshold: f64,
    pub iterations: usize,
    /// `getattr(..., "cw_mutual_nn", True)`.
    pub mutual_nn: bool,
    /// `getattr(..., "cw_min_member_similarity", 0.0)`.
    pub min_member_similarity: f64,
}

/// `np.linalg.norm(x, axis=1)` of float32 rows.
fn row_norm(row: &[f32]) -> f32 {
    let sq: Vec<f32> = row.iter().map(|v| v * v).collect();
    np_pairwise_sum_f32(&sq).sqrt()
}

/// `NearestNeighbors(n_neighbors, metric="cosine").fit(x).kneighbors(x)`:
/// per row the `n_neighbors` smallest float32 cosine distances (ties by
/// index) and their indices.
pub fn cosine_knn(x: &[f32], n: usize, d: usize, n_neighbors: usize) -> Vec<Vec<(usize, f32)>> {
    // sklearn.preprocessing.normalize
    let normed: Vec<f32> = x
        .chunks(d)
        .flat_map(|row| {
            let norm = row_norm(row);
            let norm = if norm == 0.0 { 1.0 } else { norm };
            row.iter().map(move |v| v / norm).collect::<Vec<f32>>()
        })
        .collect();
    let m = DMatrix::from_row_slice(n, d, &normed);
    let mt = m.transpose();
    let workers = std::thread::available_parallelism().map_or(1, |w| w.get());
    let chunk = n.div_ceil(workers).clamp(1, 2048);
    let mut out: Vec<Vec<(usize, f32)>> = Vec::with_capacity(n);
    let starts: Vec<usize> = (0..n).step_by(chunk).collect();
    for group in starts.chunks(workers) {
        let parts: Vec<Vec<Vec<(usize, f32)>>> = std::thread::scope(|scope| {
            let handles: Vec<_> = group
                .iter()
                .map(|&start| {
                    let (m, mt) = (&m, &mt);
                    scope.spawn(move || {
                        let rows = chunk.min(n - start);
                        let sims = m.rows(start, rows) * mt; // rows × n
                        (0..rows)
                            .map(|r| {
                                let mut row: Vec<(usize, f32)> = (0..n)
                                    .map(|j| {
                                        let s = sims[(r, j)];
                                        // S *= -1; S += 1; clip(0, 2); the
                                        // diagonal is 0 when X is Y.
                                        let dist = if j == start + r {
                                            0.0
                                        } else {
                                            (1.0 - s).clamp(0.0, 2.0)
                                        };
                                        (j, dist)
                                    })
                                    .collect();
                                let kk = n_neighbors.min(n);
                                if kk < n {
                                    row.select_nth_unstable_by(kk - 1, |a, b| {
                                        a.1.total_cmp(&b.1).then(a.0.cmp(&b.0))
                                    });
                                    row.truncate(kk);
                                }
                                row.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
                                row
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("k-NN worker"))
                .collect()
        });
        out.extend(parts.into_iter().flatten());
    }
    out
}

/// networkx `Graph` with insertion-ordered adjacency and shared edge data.
struct Graph {
    adj: Vec<Vec<(usize, usize)>>, // (neighbour, edge id)
    weights: Vec<f32>,
    edge_ids: std::collections::HashMap<(usize, usize), usize>,
}

impl Graph {
    fn new(n: usize) -> Graph {
        Graph {
            adj: vec![Vec::new(); n],
            weights: Vec::new(),
            edge_ids: std::collections::HashMap::new(),
        }
    }

    fn add_edge(&mut self, u: usize, v: usize, w: f32) {
        let key = (u.min(v), u.max(v));
        if let Some(&id) = self.edge_ids.get(&key) {
            self.weights[id] = w;
            return;
        }
        let id = self.weights.len();
        self.weights.push(w);
        self.edge_ids.insert(key, id);
        self.adj[u].push((v, id));
        if u != v {
            self.adj[v].push((u, id));
        }
    }
}

/// `_cluster_embeddings_chinese_whispers(face_ids, embeddings)` on float32
/// rows (`n × d`): labels after the purity pass (noise -1).
pub fn chinese_whispers(x: &[f32], n: usize, d: usize, s: &CwSettings) -> Vec<i64> {
    if n == 0 {
        return Vec::new();
    }
    let knn = cosine_knn(x, n, d, (s.k_neighbors + 1).min(n));
    let neighbor_sets: Vec<std::collections::HashSet<usize>> = knn
        .iter()
        .map(|row| row.iter().skip(1).map(|(j, _)| *j).collect())
        .collect();
    let threshold = s.threshold as f32;
    let mut g = Graph::new(n);
    for (i, row) in knn.iter().enumerate() {
        for &(j, dist) in row.iter().skip(1) {
            if j == i {
                continue;
            }
            if s.mutual_nn && !neighbor_sets[j].contains(&i) {
                continue;
            }
            let similarity = 1.0f32 - dist;
            if similarity > threshold {
                g.add_edge(i, j, similarity);
            }
        }
    }
    let mut labels: Vec<usize> = (0..n).collect();
    let mut rng = Pcg64::new(42);
    let mut nodes: Vec<usize> = (0..n).collect();
    for _ in 0..s.iterations {
        rng.shuffle(&mut nodes);
        let mut changed = false;
        for &node in &nodes {
            if g.adj[node].is_empty() {
                continue;
            }
            // dict insertion order: (label, score)
            let mut scores: Vec<(usize, f32)> = Vec::new();
            for &(nb, id) in &g.adj[node] {
                let label = labels[nb];
                let w = g.weights[id];
                match scores.iter_mut().find(|(l, _)| *l == label) {
                    Some((_, sc)) => *sc += w,
                    None => scores.push((label, w)),
                }
            }
            let mut best = scores[0];
            for &(l, sc) in &scores[1..] {
                if sc > best.1 {
                    best = (l, sc);
                }
            }
            if labels[node] != best.0 {
                labels[node] = best.0;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut distinct: Vec<usize> = labels.clone();
    distinct.sort_unstable();
    distinct.dedup();
    let numbered: Vec<i64> = labels
        .iter()
        .map(|l| distinct.binary_search(l).expect("label") as i64)
        .collect();
    trim_clusters_by_centroid_similarity(&numbered, x, d, s.min_member_similarity, 3).0
}

/// `_trim_clusters_by_centroid_similarity(labels, embeddings, min_similarity)`:
/// demotes members whose cosine to the (re-computed) centroid is below
/// `min_similarity`; returns the labels and the number demoted.
pub fn trim_clusters_by_centroid_similarity(
    labels: &[i64],
    x: &[f32],
    d: usize,
    min_similarity: f64,
    max_iterations: usize,
) -> (Vec<i64>, usize) {
    if labels.is_empty() || min_similarity <= 0.0 {
        return (labels.to_vec(), 0);
    }
    let normed: Vec<f32> = x
        .chunks(d)
        .flat_map(|row| {
            let norm = row_norm(row);
            let norm = if norm == 0.0 { 1.0 } else { norm };
            row.iter().map(move |v| v / norm).collect::<Vec<f32>>()
        })
        .collect();
    let row = |i: usize| &normed[i * d..(i + 1) * d];
    let mut out = labels.to_vec();
    let mut dropped = 0;
    let mut ids: Vec<i64> = labels.iter().copied().filter(|l| *l >= 0).collect();
    ids.sort_unstable();
    ids.dedup();
    let min_sim = min_similarity as f32;
    for id in ids {
        let mut members: Vec<usize> = (0..labels.len()).filter(|&i| labels[i] == id).collect();
        for _ in 0..max_iterations {
            if members.len() < 2 {
                break;
            }
            // mean(axis=0) in float32: rows accumulate in order.
            let mut centroid = vec![0f32; d];
            for &m in &members {
                for (c, v) in centroid.iter_mut().zip(row(m)) {
                    *c += v;
                }
            }
            for c in &mut centroid {
                *c /= members.len() as f32;
            }
            // np.linalg.norm of a vector: sqrt(dot(x, x)).
            let norm = centroid
                .iter()
                .map(|v| f64::from(*v) * f64::from(*v))
                .sum::<f64>()
                .sqrt();
            if norm <= 0.0 || !norm.is_finite() {
                break;
            }
            for c in &mut centroid {
                *c /= norm as f32;
            }
            let keep: Vec<bool> = members
                .iter()
                .map(|&m| {
                    let s = row(m)
                        .iter()
                        .zip(&centroid)
                        .map(|(a, b)| f64::from(*a) * f64::from(*b))
                        .sum::<f64>();
                    (s as f32) >= min_sim
                })
                .collect();
            if keep.iter().all(|k| *k) {
                break;
            }
            let mut kept = Vec::with_capacity(members.len());
            for (m, k) in members.iter().zip(keep) {
                if k {
                    kept.push(*m);
                } else {
                    out[*m] = -1;
                    dropped += 1;
                }
            }
            members = kept;
        }
    }
    (out, dropped)
}
