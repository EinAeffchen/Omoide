//! §10.2 HDBSCAN row (P2-9): `fixtures/out/cluster/<case>/`. Per case:
//! 1. HDBSCAN on Python's own input (`pca_input.npy`) against
//!    `attempt0_labels/probabilities.npy`: ARI ≥ 0.98, noise within ±1 pt;
//! 2. the full `_cluster_embeddings_hdbscan` (normalize, PCA, attempts,
//!    membership demotion) from `embeddings.npy` against `final_labels.npy`.
//!
//! `cargo test --release -p parity --test cluster -- --ignored`.

use std::collections::HashMap;

use ndarray::{Array1, Array2};
use ndarray_npy::read_npy;
use omoide_ml::cluster::{
    self, Hdbscan, HdbscanSettings, SelectionMethod, cluster_embeddings_hdbscan,
};
use parity::fixtures_dir;
use serde::Deserialize;

#[derive(Deserialize)]
struct Meta {
    attempts: Vec<AttemptMeta>,
    settings: SettingsMeta,
}

#[derive(Deserialize)]
struct AttemptMeta {
    params: Params,
}

#[derive(Deserialize)]
struct Params {
    min_cluster_size: usize,
    min_samples: usize,
    cluster_selection_method: String,
    cluster_selection_epsilon: f64,
}

#[derive(Deserialize)]
struct SettingsMeta {
    person_min_face_count: i64,
    hdbscan_min_cluster_size: i64,
    hdbscan_min_samples: i64,
    hdbscan_cluster_selection_method: String,
    hdbscan_cluster_selection_epsilon: f64,
    hdbscan_min_membership_probability: f64,
}

/// Adjusted Rand index (noise is one more label, as sklearn treats it).
fn ari(a: &[i64], b: &[i64]) -> f64 {
    let n = a.len() as f64;
    let mut table: HashMap<(i64, i64), f64> = HashMap::new();
    let mut ra: HashMap<i64, f64> = HashMap::new();
    let mut rb: HashMap<i64, f64> = HashMap::new();
    for (x, y) in a.iter().zip(b) {
        *table.entry((*x, *y)).or_default() += 1.0;
        *ra.entry(*x).or_default() += 1.0;
        *rb.entry(*y).or_default() += 1.0;
    }
    let c2 = |v: f64| v * (v - 1.0) / 2.0;
    let index: f64 = table.values().map(|v| c2(*v)).sum();
    let sa: f64 = ra.values().map(|v| c2(*v)).sum();
    let sb: f64 = rb.values().map(|v| c2(*v)).sum();
    let expected = sa * sb / c2(n);
    let max = (sa + sb) / 2.0;
    if (max - expected).abs() < f64::EPSILON {
        return 1.0;
    }
    (index - expected) / (max - expected)
}

fn noise(l: &[i64]) -> f64 {
    l.iter().filter(|v| **v == -1).count() as f64 / l.len() as f64
}

fn clusters(l: &[i64]) -> usize {
    cluster::summarize_labels(l).0
}

#[test]
#[ignore = "runs HDBSCAN on up to 10k points; run with --release --ignored"]
fn hdbscan_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let mut errors = Vec::new();
    for case in [
        "synthetic_200",
        "synthetic_2000",
        "real_faces",
        "synthetic_10000",
    ] {
        let dir = root.join("out/cluster").join(case);
        let meta: Meta =
            serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
        let input: Array2<f64> = read_npy(dir.join("pca_input.npy")).unwrap();
        let want_labels: Array1<i64> = read_npy(dir.join("attempt0_labels.npy")).unwrap();
        let want_probs: Array1<f64> = read_npy(dir.join("attempt0_probabilities.npy")).unwrap();
        let p = &meta.attempts[0].params;
        let h = Hdbscan {
            min_cluster_size: p.min_cluster_size,
            min_samples: p.min_samples,
            method: SelectionMethod::parse(&p.cluster_selection_method).unwrap(),
            epsilon: p.cluster_selection_epsilon,
        };
        let (n, dim) = input.dim();
        let started = std::time::Instant::now();
        let got = h.fit(input.as_slice().unwrap(), n, dim);
        let fit_s = started.elapsed().as_secs_f64();
        let want = want_labels.to_vec();
        let a = ari(&got.labels, &want);
        let same = got.labels == want;
        let max_prob = got
            .probabilities
            .iter()
            .zip(want_probs.iter())
            .map(|(x, y)| (x - y).abs())
            .fold(0.0, f64::max);
        println!(
            "{case}: n={n} d={dim} HDBSCAN on Python's input: ARI {a:.5}, labels identical {same}, clusters {} vs {}, \
             noise {:.4} vs {:.4}, max prob diff {max_prob:.2e}, {fit_s:.2}s",
            clusters(&got.labels),
            clusters(&want),
            noise(&got.labels),
            noise(&want)
        );
        if a < 0.98 || (noise(&got.labels) - noise(&want)).abs() > 0.01 {
            errors.push(format!("{case}: HDBSCAN row fails"));
        }

        let emb: Array2<f32> = read_npy(dir.join("embeddings.npy")).unwrap();
        // PCA output vs Python's HDBSCAN input, per column up to sign.
        let (en, ed) = emb.dim();
        let (mine, md) = cluster::hdbscan_input(emb.as_slice().unwrap(), en, ed);
        assert_eq!(md, dim, "{case}: PCA dimension");
        let mut pca_diff = 0f64;
        for c in 0..dim {
            let dot: f64 = (0..n).map(|r| mine[r * dim + c] * input[[r, c]]).sum();
            let sign = if dot < 0.0 { -1.0 } else { 1.0 };
            for r in 0..n {
                pca_diff = pca_diff.max((sign * mine[r * dim + c] - input[[r, c]]).abs());
            }
        }
        println!("{case}: HDBSCAN input (normalize + PCA) max abs diff to Python's {pca_diff:.2e}");
        let final_want: Array1<i64> = read_npy(dir.join("final_labels.npy")).unwrap();
        let s = &meta.settings;
        let settings = HdbscanSettings {
            person_min_face_count: s.person_min_face_count,
            min_cluster_size: s.hdbscan_min_cluster_size,
            min_samples: s.hdbscan_min_samples,
            cluster_selection_method: s.hdbscan_cluster_selection_method.clone(),
            cluster_selection_epsilon: s.hdbscan_cluster_selection_epsilon,
            min_membership_probability: s.hdbscan_min_membership_probability,
        };
        let started = std::time::Instant::now();
        let (labels, attempts) =
            cluster_embeddings_hdbscan(emb.as_slice().unwrap(), en, ed, &settings).unwrap();
        let final_want = final_want.to_vec();
        let fa = ari(&labels, &final_want);
        println!(
            "{case}: full pipeline: attempts {} vs {}, ARI {fa:.5}, clusters {} vs {}, noise {:.4} vs {:.4}, {:.2}s",
            attempts.len(),
            meta.attempts.len(),
            clusters(&labels),
            clusters(&final_want),
            noise(&labels),
            noise(&final_want),
            started.elapsed().as_secs_f64()
        );
        if fa < 0.98 || (noise(&labels) - noise(&final_want)).abs() > 0.01 {
            errors.push(format!("{case}: full pipeline fails"));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[derive(Deserialize)]
struct CwMeta {
    cw_settings: CwSettingsMeta,
}

#[derive(Deserialize)]
struct CwSettingsMeta {
    cw_k_neighbors: usize,
    cw_threshold: f64,
    cw_iterations: usize,
    cw_min_member_similarity: f64,
}

#[derive(Deserialize)]
struct Prototypes {
    k: usize,
    persons: std::collections::BTreeMap<String, PersonProtos>,
}

#[derive(Deserialize)]
struct PersonProtos {
    n: usize,
    prototypes: Vec<Vec<f32>>,
}

#[derive(Deserialize)]
struct Ids {
    person_ids: Vec<Option<i64>>,
}

/// §10.2 prototype row and the Chinese Whispers labels (P2-10).
#[test]
#[ignore = "reads the cluster fixtures; run with --release --ignored"]
fn chinese_whispers_and_prototypes_match_python() {
    let Some(root) = fixtures_dir() else { return };
    let dir = root.join("out/cluster/real_faces");
    let meta: CwMeta =
        serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
    let emb: Array2<f32> = read_npy(dir.join("embeddings.npy")).unwrap();
    let (n, d) = emb.dim();
    let want: Array1<i64> = read_npy(dir.join("chinese_whispers_labels.npy")).unwrap();
    let c = &meta.cw_settings;
    let settings = cluster::CwSettings {
        k_neighbors: c.cw_k_neighbors,
        threshold: c.cw_threshold,
        iterations: c.cw_iterations,
        mutual_nn: true,
        min_member_similarity: c.cw_min_member_similarity,
    };
    let started = std::time::Instant::now();
    let got = cluster::chinese_whispers(emb.as_slice().unwrap(), n, d, &settings);
    let want = want.to_vec();
    let a = ari(&got, &want);
    println!(
        "Chinese Whispers: n={n}, ARI {a:.5}, clusters {} vs {}, noise {:.4} vs {:.4}, {:.2}s",
        clusters(&got),
        clusters(&want),
        noise(&got),
        noise(&want),
        started.elapsed().as_secs_f64()
    );

    // Prototypes per stored person (vectors normalized as the dumper did).
    let protos: Prototypes = serde_json::from_str(
        &std::fs::read_to_string(root.join("out/cluster/prototypes.json")).unwrap(),
    )
    .unwrap();
    let ids: Ids =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ids.json")).unwrap()).unwrap();
    let (mut min_cos, mut count_mismatch) = (1f64, 0usize);
    for (pid, want_p) in &protos.persons {
        let pid: i64 = pid.parse().unwrap();
        let mut vecs = Vec::new();
        for (i, p) in ids.person_ids.iter().enumerate() {
            if *p == Some(pid) {
                let row = emb.row(i);
                let norm = row.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
                vecs.extend(row.iter().map(|v| v / norm));
            }
        }
        assert_eq!(vecs.len() / d, want_p.n);
        let got_p = cluster::prototypes::compute_person_prototypes(&vecs, d, protos.k);
        if got_p.len() / d != want_p.prototypes.len() {
            count_mismatch += 1;
            continue;
        }
        for (j, w) in want_p.prototypes.iter().enumerate() {
            min_cos = min_cos.min(parity::cosine(&got_p[j * d..(j + 1) * d], w));
        }
    }
    println!(
        "prototypes: {} persons, count mismatches {count_mismatch}, min cosine {min_cos:.6}",
        protos.persons.len()
    );
    assert!(a >= 0.98, "Chinese Whispers ARI {a}");
    assert!(
        count_mismatch == 0 && min_cos >= 0.9999,
        "prototypes differ"
    );
}

#[derive(Deserialize)]
struct Matching {
    person_ids: Vec<i64>,
    assignments: Vec<i64>,
    threshold: f64,
    margin: f64,
}

/// Matching faces to known persons (P2-10): prototype matrix and chunk
/// scoring against `scripts/rust_port/dump_matching_fixture.py`.
#[test]
#[ignore = "reads the cluster fixtures; run with --release --ignored"]
fn matching_matches_python() {
    let Some(root) = fixtures_dir() else { return };
    let dir = root.join("out/cluster/real_faces");
    let want: Matching =
        serde_json::from_str(&std::fs::read_to_string(dir.join("matching.json")).unwrap()).unwrap();
    let emb: Array2<f32> = read_npy(dir.join("embeddings.npy")).unwrap();
    let (_, d) = emb.dim();
    let ids: Ids =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ids.json")).unwrap()).unwrap();
    let mut grouped: indexmap::IndexMap<i64, Vec<f32>> = indexmap::IndexMap::new();
    for (i, p) in ids.person_ids.iter().enumerate() {
        let Some(pid) = p else { continue };
        let vecs = grouped.entry(*pid).or_default();
        if vecs.len() / d >= 64 {
            continue;
        }
        let row = emb.row(i);
        let norm = row
            .iter()
            .map(|v| f64::from(*v) * f64::from(*v))
            .sum::<f64>()
            .sqrt() as f32;
        vecs.extend(row.iter().map(|v| v / norm));
    }
    let (mut pids, mut matrix) = (Vec::new(), Vec::new());
    for (pid, vecs) in &grouped {
        let k = cluster::prototypes::prototype_count(vecs.len() / d, 3);
        let protos = cluster::prototypes::compute_person_prototypes(vecs, d, k);
        for _ in 0..protos.len() / d {
            pids.push(*pid);
        }
        matrix.extend(protos);
    }
    assert_eq!(pids, want.person_ids, "prototype rows per person");
    let got: Vec<i64> = emb
        .as_slice()
        .unwrap()
        .chunks(512 * d)
        .flat_map(|chunk| {
            cluster::prototypes::match_chunk(chunk, d, &pids, &matrix, want.threshold, want.margin)
        })
        .map(|a| a.unwrap_or(-1))
        .collect();
    let differ = got
        .iter()
        .zip(&want.assignments)
        .filter(|(a, b)| a != b)
        .count();
    println!(
        "matching: {} faces, {} assigned (Python {}), {differ} differ",
        got.len(),
        got.iter().filter(|a| **a > 0).count(),
        want.assignments.iter().filter(|a| **a > 0).count()
    );
    assert_eq!(differ, 0, "assignments differ");
}
