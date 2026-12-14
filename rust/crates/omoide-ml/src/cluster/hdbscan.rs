//! HDBSCAN as the `hdbscan` 0.8.41 library runs it for Omoide: euclidean
//! metric, `algorithm="best"` on 64-d input (`_hdbscan_prims_kdtree`), no
//! `allow_single_cluster`, `match_reference_implementation`, persistence or
//! max cluster size.
//!
//! 1. Core distance: distance to the `min_samples`-th neighbour, the point
//!    itself included at rank 0 (`KDTree.query(k=min_samples + 1)`).
//! 2. Prim's MST over mutual reachability `max(core_a, core_b, d(a, b))`
//!    (`mst_linkage_core_vector`, same visiting and tie rules).
//! 3. Edges sorted by weight, union-find into a single-linkage tree (`label`).
//!    numpy sorts with an unstable quicksort; equal weights are ordered by MST
//!    position here, which can only change the dendrogram where weights tie.
//! 4. `condense_tree`, `compute_stability`, `get_clusters` (EOM with the f32
//!    subtree stability, or leaf; epsilon search), labels and probabilities.

/// `cluster_selection_method`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMethod {
    Eom,
    Leaf,
}

impl SelectionMethod {
    pub fn parse(name: &str) -> Option<SelectionMethod> {
        match name {
            "eom" => Some(SelectionMethod::Eom),
            "leaf" => Some(SelectionMethod::Leaf),
            _ => None,
        }
    }
}

/// `hdbscan.HDBSCAN(...)` parameters Omoide sets.
#[derive(Debug, Clone, Copy)]
pub struct Hdbscan {
    pub min_cluster_size: usize,
    pub min_samples: usize,
    pub method: SelectionMethod,
    pub epsilon: f64,
}

/// `labels_` (noise = -1) and `probabilities_`.
#[derive(Debug, Clone, PartialEq)]
pub struct HdbscanResult {
    pub labels: Vec<i64>,
    pub probabilities: Vec<f64>,
}

/// One condensed-tree row.
#[derive(Debug, Clone, Copy)]
struct Row {
    parent: usize,
    child: usize,
    lambda: f64,
    size: usize,
}

/// `EuclideanDistance.dist`: sequential sum of squares, then `sqrt`.
#[inline]
fn euclidean(a: &[f64], b: &[f64]) -> f64 {
    let mut d = 0.0;
    for (x, y) in a.iter().zip(b) {
        let t = x - y;
        d += t * t;
    }
    d.sqrt()
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Runs `f(i)` for `0..n` on all cores, results in index order.
fn par_map<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let workers = threads().min(n.max(1));
    let chunk = n.div_ceil(workers.max(1)).max(1);
    let mut parts: Vec<Vec<T>> = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..n)
            .step_by(chunk)
            .map(|start| {
                let f = &f;
                scope.spawn(move || (start..(start + chunk).min(n)).map(f).collect::<Vec<T>>())
            })
            .collect();
        parts = handles
            .into_iter()
            .map(|h| h.join().expect("worker panicked"))
            .collect();
    });
    parts.into_iter().flatten().collect()
}

/// Distance of each point to its `k`-th nearest neighbour, itself at rank 0.
fn core_distances(data: &[f64], n: usize, dim: usize, k: usize) -> Vec<f64> {
    par_map(n, |i| {
        let row = &data[i * dim..(i + 1) * dim];
        let mut d: Vec<f64> = (0..n)
            .map(|j| euclidean(row, &data[j * dim..(j + 1) * dim]))
            .collect();
        let kk = k.min(n - 1);
        let (_, kth, _) = d.select_nth_unstable_by(kk, f64::total_cmp);
        *kth
    })
}

/// `mst_linkage_core_vector` (alpha 1): `(source, new node, distance)`.
fn prim_mst(data: &[f64], n: usize, dim: usize, core: &[f64]) -> Vec<(usize, usize, f64)> {
    let mut in_tree = vec![false; n];
    let mut current_distances = vec![f64::INFINITY; n];
    let mut current_sources = vec![1usize; n];
    let mut result = Vec::with_capacity(n.saturating_sub(1));
    let mut current = 0usize;
    let workers = threads();
    let parallel = n >= 4096 && workers > 1;
    let mut left = vec![0f64; n];
    for _ in 1..n {
        in_tree[current] = true;
        let cur_core = core[current];
        let cur_row = &data[current * dim..(current + 1) * dim];
        // The distances from the current node (the hot loop) in parallel; the
        // selection below stays sequential to keep Python's tie rules.
        if parallel {
            let chunk = n.div_ceil(workers);
            std::thread::scope(|scope| {
                for (ci, out) in left.chunks_mut(chunk).enumerate() {
                    let in_tree = &in_tree;
                    scope.spawn(move || {
                        for (o, j) in out.iter_mut().zip(ci * chunk..) {
                            if !in_tree[j] {
                                *o = euclidean(cur_row, &data[j * dim..(j + 1) * dim]);
                            }
                        }
                    });
                }
            });
        } else {
            for j in 0..n {
                if !in_tree[j] {
                    left[j] = euclidean(cur_row, &data[j * dim..(j + 1) * dim]);
                }
            }
        }
        let mut new_distance = f64::MAX;
        let mut source_node = 0usize;
        let mut new_node = 0usize;
        for j in 0..n {
            if in_tree[j] {
                continue;
            }
            let right_value = current_distances[j];
            let right_source = current_sources[j];
            let mut left_value = left[j];
            let core_value = core[j];
            if cur_core > right_value || core_value > right_value || left_value > right_value {
                if right_value < new_distance {
                    new_distance = right_value;
                    source_node = right_source;
                    new_node = j;
                }
                continue;
            }
            if core_value > cur_core {
                if core_value > left_value {
                    left_value = core_value;
                }
            } else if cur_core > left_value {
                left_value = cur_core;
            }
            if left_value < right_value {
                current_distances[j] = left_value;
                current_sources[j] = current;
                if left_value < new_distance {
                    new_distance = left_value;
                    source_node = current;
                    new_node = j;
                }
            } else if right_value < new_distance {
                new_distance = right_value;
                source_node = right_source;
                new_node = j;
            }
        }
        result.push((source_node, new_node, new_distance));
        current = new_node;
    }
    result
}

/// A single-linkage merge: `(left, right, distance, size)` in scipy format.
type Merge = (usize, usize, f64, usize);

/// `label`: union-find over the sorted MST edges.
fn single_linkage(mut mst: Vec<(usize, usize, f64)>, n: usize) -> Vec<Merge> {
    mst.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut parent = vec![usize::MAX; 2 * n - 1];
    let mut size: Vec<usize> = (0..2 * n - 1).map(|i| usize::from(i < n)).collect();
    let mut next_label = n;
    let find = |parent: &mut Vec<usize>, mut x: usize| {
        let p0 = x;
        while parent[x] != usize::MAX {
            x = parent[x];
        }
        let mut p = p0;
        while p != x && parent[p] != x {
            let next = parent[p];
            parent[p] = x;
            p = next;
        }
        x
    };
    let mut out = Vec::with_capacity(mst.len());
    for (a, b, delta) in mst {
        let aa = find(&mut parent, a);
        let bb = find(&mut parent, b);
        out.push((aa, bb, delta, size[aa] + size[bb]));
        size[next_label] = size[aa] + size[bb];
        parent[aa] = next_label;
        parent[bb] = next_label;
        next_label += 1;
    }
    out
}

/// `bfs_from_hierarchy`: the nodes below `root`, breadth first.
fn bfs_hierarchy(hierarchy: &[Merge], root: usize, n: usize) -> Vec<usize> {
    let mut result = Vec::new();
    let mut to_process = vec![root];
    while !to_process.is_empty() {
        result.extend_from_slice(&to_process);
        to_process = to_process
            .iter()
            .filter(|&&x| x >= n)
            .flat_map(|&x| {
                let m = hierarchy[x - n];
                [m.0, m.1]
            })
            .collect();
    }
    result
}

/// `condense_tree(hierarchy, min_cluster_size)`.
fn condense_tree(hierarchy: &[Merge], n: usize, min_cluster_size: usize) -> Vec<Row> {
    let root = 2 * hierarchy.len();
    let num_points = root / 2 + 1;
    debug_assert_eq!(num_points, n);
    let mut next_label = num_points + 1;
    let node_list = bfs_hierarchy(hierarchy, root, n);
    let mut relabel = vec![0usize; root + 1];
    relabel[root] = num_points;
    let mut ignore = vec![false; node_list.len().max(root + 1)];
    let mut rows = Vec::new();
    let count = |node: usize| {
        if node >= num_points {
            hierarchy[node - num_points].3
        } else {
            1
        }
    };
    for &node in &node_list {
        if ignore[node] || node < num_points {
            continue;
        }
        let (left, right, dist, _) = hierarchy[node - num_points];
        let lambda = if dist > 0.0 {
            1.0 / dist
        } else {
            f64::INFINITY
        };
        let (lc, rc) = (count(left), count(right));
        let parent_label = relabel[node];
        let fall_out = |rows: &mut Vec<Row>, ignore: &mut Vec<bool>, sub_root: usize| {
            for sub in bfs_hierarchy(hierarchy, sub_root, n) {
                if sub < num_points {
                    rows.push(Row {
                        parent: parent_label,
                        child: sub,
                        lambda,
                        size: 1,
                    });
                }
                ignore[sub] = true;
            }
        };
        if lc >= min_cluster_size && rc >= min_cluster_size {
            relabel[left] = next_label;
            next_label += 1;
            rows.push(Row {
                parent: relabel[node],
                child: relabel[left],
                lambda,
                size: lc,
            });
            relabel[right] = next_label;
            next_label += 1;
            rows.push(Row {
                parent: relabel[node],
                child: relabel[right],
                lambda,
                size: rc,
            });
        } else if lc < min_cluster_size && rc < min_cluster_size {
            fall_out(&mut rows, &mut ignore, left);
            fall_out(&mut rows, &mut ignore, right);
        } else if lc < min_cluster_size {
            relabel[right] = relabel[node];
            fall_out(&mut rows, &mut ignore, left);
        } else {
            relabel[left] = relabel[node];
            fall_out(&mut rows, &mut ignore, right);
        }
    }
    rows
}

/// numpy's float64 `add.reduce` of a short list (`np.sum([...])`).
fn np_sum(values: &[f64]) -> f64 {
    let n = values.len();
    if n < 8 {
        return values.iter().fold(-0.0, |a, v| a + v);
    }
    if n <= 128 {
        let mut r: [f64; 8] = std::array::from_fn(|j| values[j]);
        let end = n - n % 8;
        let mut i = 8;
        while i < end {
            for j in 0..8 {
                r[j] += values[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        for v in &values[end..] {
            res += v;
        }
        return res;
    }
    let mut n2 = n / 2;
    n2 -= n2 % 8;
    np_sum(&values[..n2]) + np_sum(&values[n2..])
}

/// hdbscan's `relative_validity_` (F6), kept for evaluations: LATER-2
/// found it picks the same attempt as Python's fallback score on the Full
/// library, so clustering doesn't use it. Per cluster, its density
/// sparseness (longest internal MST edge) against its density separation
/// (shortest MST edge to another cluster), weighted by size over all points.
/// Clusters without an edge to another cluster get twice the longest edge
/// (or, with one cluster, twice the shortest edge to noise). `labels` are
/// 0..k with -1 for noise; 0.0 without clusters, like the Python property.
pub fn relative_validity(mst: &[(usize, usize, f64)], labels: &[i64]) -> f64 {
    let k = labels
        .iter()
        .copied()
        .max()
        .map_or(0, |m| (m + 1).max(0) as usize);
    let mut sizes = vec![0usize; k];
    for &l in labels.iter().filter(|l| **l >= 0) {
        sizes[l as usize] += 1;
    }
    let mut sparseness = vec![0f64; k];
    let mut separation = vec![f64::INFINITY; k];
    let (mut min_outlier_sep, mut max_distance) = (f64::INFINITY, 0f64);
    for &(a, b, length) in mst {
        let (la, lb) = (labels[a], labels[b]);
        max_distance = max_distance.max(length);
        if la < 0 && lb < 0 {
            continue;
        }
        if la < 0 || lb < 0 {
            min_outlier_sep = min_outlier_sep.min(length);
            continue;
        }
        let (la, lb) = (la as usize, lb as usize);
        if la == lb {
            sparseness[la] = sparseness[la].max(length);
        } else {
            separation[la] = separation[la].min(length);
            separation[lb] = separation[lb].min(length);
        }
    }
    if min_outlier_sep.is_infinite() {
        min_outlier_sep = max_distance;
    }
    let correction = 2.0 * if k > 1 { max_distance } else { min_outlier_sep };
    let total = labels.len() as f64;
    (0..k)
        .map(|i| {
            let sep = if separation[i].is_infinite() {
                correction
            } else {
                separation[i]
            };
            let v = (sep - sparseness[i]) / sep.max(sparseness[i]);
            sizes[i] as f64 * v / total
        })
        .sum()
}

impl Hdbscan {
    /// `fit` on row-major `n × dim` float64 data.
    pub fn fit(&self, data: &[f64], n: usize, dim: usize) -> HdbscanResult {
        assert_eq!(data.len(), n * dim, "data shape");
        if n == 0 {
            return HdbscanResult {
                labels: Vec::new(),
                probabilities: Vec::new(),
            };
        }
        if n == 1 {
            return HdbscanResult {
                labels: vec![-1],
                probabilities: vec![0.0],
            };
        }
        // hdbscan(): min_samples = min(size - 1, min_samples), at least 1.
        let min_samples = self.min_samples.min(n - 1).max(1);
        let core = core_distances(data, n, dim, min_samples);
        let mst = prim_mst(data, n, dim, &core);
        let hierarchy = single_linkage(mst, n);
        let tree = condense_tree(&hierarchy, n, self.min_cluster_size);
        self.extract(&tree, n)
    }

    /// `compute_stability` + `get_clusters` + labelling + probabilities.
    fn extract(&self, tree: &[Row], n: usize) -> HdbscanResult {
        let noise = HdbscanResult {
            labels: vec![-1; n],
            probabilities: vec![0.0; n],
        };
        if tree.is_empty() {
            return noise;
        }
        let root = tree.iter().map(|r| r.parent).min().expect("rows");
        let max_parent = tree.iter().map(|r| r.parent).max().expect("rows");
        let max_child = tree.iter().map(|r| r.child).max().expect("rows").max(root);
        let mut births = vec![f64::NAN; max_child + 1];
        for r in tree {
            let b = &mut births[r.child];
            *b = if b.is_nan() {
                r.lambda
            } else {
                b.min(r.lambda)
            };
        }
        births[root] = 0.0;
        let mut stability = vec![0f64; max_parent + 1];
        for r in tree {
            stability[r.parent] += (r.lambda - births[r.parent]) * r.size as f64;
        }
        // deaths = max_lambdas(tree)
        let mut deaths = vec![0f64; max_parent + 1];
        for r in tree {
            deaths[r.parent] = deaths[r.parent].max(r.lambda);
        }
        let cluster_rows: Vec<&Row> = tree.iter().filter(|r| r.size > 1).collect();
        let mut cluster_parent = vec![usize::MAX; max_parent + 1];
        let mut node_lambda = vec![f64::NAN; max_parent + 1];
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); max_parent + 1];
        for r in &cluster_rows {
            cluster_parent[r.child] = r.parent;
            node_lambda[r.child] = r.lambda;
            children[r.parent].push(r.child);
        }
        // node_list: the cluster ids, descending, root excluded.
        let node_list: Vec<usize> = ((root + 1)..=max_parent).rev().collect();
        let mut is_cluster = vec![false; max_parent + 1];
        for &c in &node_list {
            is_cluster[c] = true;
        }
        let subtree = |node: usize| -> Vec<usize> {
            let mut out = vec![node];
            let mut i = 0;
            while i < out.len() {
                out.extend_from_slice(&children[out[i]]);
                i += 1;
            }
            out
        };
        match self.method {
            SelectionMethod::Eom => {
                for &node in &node_list {
                    let child_stab: Vec<f64> =
                        children[node].iter().map(|&c| stability[c]).collect();
                    // `cdef float subtree_stability`
                    let subtree_stability = f64::from(np_sum(&child_stab) as f32);
                    if subtree_stability > stability[node] {
                        is_cluster[node] = false;
                        stability[node] = subtree_stability;
                    } else {
                        for sub in subtree(node) {
                            if sub != node {
                                is_cluster[sub] = false;
                            }
                        }
                    }
                }
                if self.epsilon != 0.0 && !cluster_rows.is_empty() {
                    let eom: Vec<usize> = node_list
                        .iter()
                        .copied()
                        .filter(|&c| is_cluster[c])
                        .collect();
                    let selected = if eom.len() == 1 && eom[0] == root {
                        Vec::new()
                    } else {
                        self.epsilon_search(&eom, root, &cluster_parent, &node_lambda, &subtree)
                    };
                    for &c in &node_list {
                        is_cluster[c] = selected.contains(&c);
                    }
                }
            }
            SelectionMethod::Leaf => {
                let leaves: Vec<usize> = if cluster_rows.is_empty() {
                    Vec::new()
                } else {
                    subtree(root)
                        .into_iter()
                        .filter(|&c| children[c].is_empty())
                        .collect()
                };
                let selected = if self.epsilon != 0.0 {
                    self.epsilon_search(&leaves, root, &cluster_parent, &node_lambda, &subtree)
                } else {
                    leaves
                };
                for &c in &node_list {
                    is_cluster[c] = selected.contains(&c);
                }
            }
        }
        let mut clusters: Vec<usize> = node_list
            .iter()
            .copied()
            .filter(|&c| is_cluster[c])
            .collect();
        clusters.sort_unstable();
        let mut label_of = vec![-1i64; max_parent + 1];
        for (i, &c) in clusters.iter().enumerate() {
            label_of[c] = i as i64;
        }
        // do_labelling: the nearest selected ancestor (selected clusters are
        // never unioned with their parent), noise under the root.
        let mut point_parent = vec![usize::MAX; n];
        let mut point_lambda = vec![0f64; n];
        for r in tree.iter().filter(|r| r.child < root) {
            point_parent[r.child] = r.parent;
            point_lambda[r.child] = r.lambda;
        }
        let mut labels = vec![-1i64; n];
        let mut probabilities = vec![0f64; n];
        for p in 0..n {
            let mut node = point_parent[p];
            while node != usize::MAX && node != root && label_of[node] < 0 {
                node = cluster_parent[node];
            }
            if node == usize::MAX || node == root {
                continue;
            }
            labels[p] = label_of[node];
            let max_lambda = deaths[node];
            probabilities[p] = if max_lambda == 0.0 || !point_lambda[p].is_finite() {
                1.0
            } else {
                point_lambda[p].min(max_lambda) / max_lambda
            };
        }
        HdbscanResult {
            labels,
            probabilities,
        }
    }

    /// `epsilon_search` (order-independent: a node's epsilon never exceeds
    /// its parent's).
    fn epsilon_search(
        &self,
        leaves: &[usize],
        root: usize,
        cluster_parent: &[usize],
        node_lambda: &[f64],
        subtree: &dyn Fn(usize) -> Vec<usize>,
    ) -> Vec<usize> {
        let mut selected = Vec::new();
        let mut processed = std::collections::HashSet::new();
        for &leaf in leaves {
            let eps = 1.0 / node_lambda[leaf];
            if eps < self.epsilon {
                if !processed.contains(&leaf) {
                    let chosen = self.traverse_upwards(leaf, root, cluster_parent, node_lambda);
                    selected.push(chosen);
                    for sub in subtree(chosen) {
                        if sub != chosen {
                            processed.insert(sub);
                        }
                    }
                }
            } else {
                selected.push(leaf);
            }
        }
        selected.sort_unstable();
        selected.dedup();
        selected
    }

    /// `traverse_upwards` without `allow_single_cluster`.
    fn traverse_upwards(
        &self,
        leaf: usize,
        root: usize,
        cluster_parent: &[usize],
        node_lambda: &[f64],
    ) -> usize {
        let mut leaf = leaf;
        loop {
            let parent = cluster_parent[leaf];
            if parent == root {
                return leaf;
            }
            if 1.0 / node_lambda[parent] > self.epsilon {
                return parent;
            }
            leaf = parent;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blobs() -> (Vec<f64>, usize) {
        // Two tight 2-d blobs of 8 points and one far outlier.
        let mut data = Vec::new();
        for i in 0..8 {
            let t = i as f64 * 0.785;
            data.extend_from_slice(&[t.cos() * 0.1, t.sin() * 0.1]);
        }
        for i in 0..8 {
            let t = i as f64 * 0.785;
            data.extend_from_slice(&[5.0 + t.cos() * 0.1, 5.0 + t.sin() * 0.12]);
        }
        data.extend_from_slice(&[20.0, -20.0]);
        (data, 17)
    }

    #[test]
    fn separates_blobs_and_marks_outlier() {
        let (data, n) = blobs();
        let h = Hdbscan {
            min_cluster_size: 4,
            min_samples: 3,
            method: SelectionMethod::Eom,
            epsilon: 0.0,
        };
        let r = h.fit(&data, n, 2);
        assert_eq!(r.labels[16], -1);
        assert!(r.labels[..8].iter().all(|&l| l == r.labels[0]) && r.labels[0] >= 0);
        assert!(r.labels[8..16].iter().all(|&l| l == r.labels[8]) && r.labels[8] >= 0);
        assert_ne!(r.labels[0], r.labels[8]);
        assert!(r.probabilities[..16].iter().all(|&p| p > 0.0 && p <= 1.0));
        assert_eq!(r.probabilities[16], 0.0);
    }

    /// F6/LATER-2: `relative_validity_` of hdbscan 0.8 (with pandas) on two
    /// blobs and scattered noise; checked to 9 digits on six larger sets.
    #[test]
    fn relative_validity_matches_hdbscan() {
        let data = [
            -0.72, -0.19, 0.01, 0.42, -0.41, -0.04, -0.08, -0.07, -0.26, 0.11, 0.09, 0.09, 0.05,
            -0.07, -0.87, 0.0, 0.52, -0.88, 0.63, -0.47, -0.35, 0.51, 0.05, -0.18, 3.39, 3.66,
            4.62, 4.2, 4.14, 3.34, 4.15, 3.22, 4.44, 4.08, 4.38, 4.55, 2.89, 4.01, 3.86, 3.87,
            3.59, 4.26, 3.6, 4.24, 3.6, 3.45, 3.4, 3.23, 3.85, 4.25, 4.34, 3.78, -1.17, 2.93, 5.94,
            5.21, 1.73, 1.08, 2.03, 3.26, 2.49, 5.12, 1.16, 4.28,
        ];
        let h = Hdbscan {
            min_cluster_size: 4,
            min_samples: 3,
            method: SelectionMethod::Eom,
            epsilon: 0.0,
        };
        let r = h.fit(&data, 32, 2);
        let clusters = r.labels.iter().copied().max().unwrap() + 1;
        let noise = r.labels.iter().filter(|l| **l < 0).count();
        assert_eq!((clusters, noise), (2, 1), "{:?}", r.labels);
        let mst = prim_mst(&data, 32, 2, &core_distances(&data, 32, 2, 3));
        let dbcv = relative_validity(&mst, &r.labels);
        assert!((dbcv - 0.13504366644883964).abs() < 1e-12, "{dbcv}");
        assert_eq!(relative_validity(&[], &[-1, -1]), 0.0);
    }

    #[test]
    fn numpy_sum_matches_pairwise() {
        let v: Vec<f64> = (0..300).map(|i| f64::from(i) * 0.1).collect();
        assert!((np_sum(&v) - 4485.0).abs() < 1e-9);
        assert_eq!(np_sum(&[]), 0.0);
    }
}
