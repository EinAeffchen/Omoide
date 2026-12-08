//! Offline reverse geocoding (`run_geocode_places` → `reverse_geocoder
//! .search(coords, mode=1)`, PLAN.md §5.10).
//!
//! Python's `reverse_geocoder` 1.5.1 builds a `cKDTree` on the raw
//! `(lat, lon)` **degrees** of `rg_cities1000.csv` (its `geodetic_in_ecef`
//! is never called) and returns the nearest city by plain euclidean distance
//! in degree space: no longitude wrap-around, no `cos(lat)` scaling (F72).
//! This module replicates that metric on the same dataset (embedded, see
//! `data/README.md`); equal distances go to the lowest CSV row.

use std::io::Read;
use std::sync::OnceLock;

use crate::MlError;

static DATASET: &[u8] = include_bytes!("../data/rg_cities1000.zip");

/// One CSV row; the strings as `csv.DictReader` returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub lat: String,
    pub lon: String,
    pub name: String,
    pub admin1: String,
    pub admin2: String,
    pub cc: String,
}

/// The loaded dataset with a static 2-d k-d tree.
pub struct Geocoder {
    places: Vec<Place>,
    points: Vec<[f64; 2]>,
    /// k-d tree over point indices: implicit median-split layout; the split
    /// values per node (heap numbering, children `2i+1`, `2i+2`).
    order: Vec<u32>,
    splits: Vec<f64>,
}

const LEAF: usize = 16;

impl Geocoder {
    /// The embedded dataset, parsed once per process (like the Python
    /// `RGeocoder` singleton).
    pub fn shared() -> Result<&'static Geocoder, MlError> {
        static SHARED: OnceLock<Result<Geocoder, String>> = OnceLock::new();
        SHARED
            .get_or_init(|| Geocoder::from_zip(DATASET).map_err(|e| e.to_string()))
            .as_ref()
            .map_err(|e| MlError::Model(e.clone()))
    }

    fn from_zip(bytes: &[u8]) -> Result<Geocoder, MlError> {
        let err = |e: &dyn std::fmt::Display| MlError::Model(format!("geocoder dataset: {e}"));
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| err(&e))?;
        let mut text = String::new();
        archive
            .by_name("rg_cities1000.csv")
            .map_err(|e| err(&e))?
            .read_to_string(&mut text)
            .map_err(|e| err(&e))?;
        Geocoder::from_csv(&text)
    }

    /// Parses `lat,lon,name,admin1,admin2,cc` (no quoting in the dataset;
    /// quoted fields are handled for custom files).
    pub fn from_csv(text: &str) -> Result<Geocoder, MlError> {
        let mut lines = text.lines();
        let header = lines.next().unwrap_or_default();
        if header.trim_end_matches('\r') != "lat,lon,name,admin1,admin2,cc" {
            return Err(MlError::Model(format!(
                "unexpected geocoder header {header:?}"
            )));
        }
        let mut places = Vec::new();
        let mut points = Vec::new();
        for (i, line) in lines.enumerate() {
            let fields = split_csv(line.trim_end_matches('\r'));
            if fields.len() != 6 {
                return Err(MlError::Model(format!("geocoder row {}: {line:?}", i + 2)));
            }
            let parse = |s: &str| {
                s.parse::<f64>().map_err(|_| {
                    MlError::Model(format!("geocoder row {}: bad coordinate {s:?}", i + 2))
                })
            };
            points.push([parse(&fields[0])?, parse(&fields[1])?]);
            let mut f = fields.into_iter();
            let mut next = || f.next().unwrap_or_default();
            places.push(Place {
                lat: next(),
                lon: next(),
                name: next(),
                admin1: next(),
                admin2: next(),
                cc: next(),
            });
        }
        if places.is_empty() {
            return Err(MlError::Model("empty geocoder dataset".into()));
        }
        let mut order: Vec<u32> = (0..points.len() as u32).collect();
        let mut splits = Vec::new();
        build(&points, &mut order, 0, 0, &mut splits);
        Ok(Geocoder {
            places,
            points,
            order,
            splits,
        })
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// The dataset rows in CSV order.
    pub fn places(&self) -> &[Place] {
        &self.places
    }

    /// The nearest place to `(lat, lon)` in degree space.
    pub fn search(&self, lat: f64, lon: f64) -> &Place {
        let mut best = (f64::INFINITY, usize::MAX);
        self.nearest(&self.order, 0, 0, [lat, lon], &mut best);
        &self.places[best.1]
    }

    /// `rg.search(coords, mode=1)`.
    pub fn search_many(&self, coords: &[(f64, f64)]) -> Vec<&Place> {
        coords
            .iter()
            .map(|&(lat, lon)| self.search(lat, lon))
            .collect()
    }

    fn nearest(
        &self,
        idx: &[u32],
        node: usize,
        depth: usize,
        q: [f64; 2],
        best: &mut (f64, usize),
    ) {
        if idx.len() <= LEAF {
            for &i in idx {
                let p = self.points[i as usize];
                let (dx, dy) = (p[0] - q[0], p[1] - q[1]);
                let d = dx * dx + dy * dy;
                let i = i as usize;
                if d < best.0 || (d == best.0 && i < best.1) {
                    *best = (d, i);
                }
            }
            return;
        }
        let axis = depth % 2;
        let mid = idx.len() / 2;
        let diff = q[axis] - self.splits[node];
        let (left, right) = ((&idx[..mid], 2 * node + 1), (&idx[mid..], 2 * node + 2));
        let (near, far) = if diff < 0.0 {
            (left, right)
        } else {
            (right, left)
        };
        self.nearest(near.0, near.1, depth + 1, q, best);
        // `<=` so equal-distance points on the other side still compete
        // for the lowest-row tie rule.
        if diff * diff <= best.0 {
            self.nearest(far.0, far.1, depth + 1, q, best);
        }
    }
}

/// Median split by alternating axis; the left half holds values <= the
/// split, the right half (from `mid`) values >= it.
fn build(points: &[[f64; 2]], idx: &mut [u32], node: usize, depth: usize, splits: &mut Vec<f64>) {
    if idx.len() <= LEAF {
        return;
    }
    let axis = depth % 2;
    let mid = idx.len() / 2;
    idx.select_nth_unstable_by(mid, |a, b| {
        points[*a as usize][axis].total_cmp(&points[*b as usize][axis])
    });
    if splits.len() <= node {
        splits.resize(node + 1, f64::NAN);
    }
    splits[node] = points[idx[mid] as usize][axis];
    let (left, right) = idx.split_at_mut(mid);
    build(points, left, 2 * node + 1, depth + 1, splits);
    build(points, right, 2 * node + 2, depth + 1, splits);
}

/// One CSV line into fields (RFC 4180 quoting).
fn split_csv(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => fields.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    fields.push(cur);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_in_degree_space_with_lowest_row_ties() {
        let csv = "lat,lon,name,admin1,admin2,cc\n\
                   0,0,A,,,AA\n\
                   0,0,B,,,BB\n\
                   10,10,C,,,CC\n\
                   50,1.5,D,,,DD\n\
                   51,0,E,\"x, y\",,EE\n";
        let g = Geocoder::from_csv(csv).unwrap();
        assert_eq!(g.search(0.1, 0.1).name, "A");
        assert_eq!(g.search(9.0, 9.0).name, "C");
        // Degree space: |(0.6, -0.6)| = 0.849 to D, |(-0.4, 0.9)| = 0.985 to
        // E -> D, although E is nearer on the ground (~60 km vs ~72 km).
        assert_eq!(g.search(50.6, 0.9).name, "D");
        assert_eq!(g.search(51.0, 0.0).admin1, "x, y");
    }

    #[test]
    fn tree_matches_brute_force() {
        let g = Geocoder::shared().unwrap();
        let brute = |lat: f64, lon: f64| {
            let mut best = (f64::INFINITY, 0usize);
            for (i, p) in g.points.iter().enumerate() {
                let d = (p[0] - lat).powi(2) + (p[1] - lon).powi(2);
                if d < best.0 {
                    best = (d, i);
                }
            }
            &g.places[best.1]
        };
        for i in 0..400 {
            let lat = -80.0 + (i as f64 * 37.7) % 160.0;
            let lon = -180.0 + (i as f64 * 91.3) % 360.0;
            assert_eq!(g.search(lat, lon), brute(lat, lon), "({lat}, {lon})");
        }
    }

    #[test]
    fn embedded_dataset_loads() {
        let g = Geocoder::shared().unwrap();
        assert_eq!(g.len(), 144_563);
        let p = g.search(35.6586, 139.7454);
        assert_eq!((p.name.as_str(), p.cc.as_str()), ("Tokyo", "JP"));
    }
}
