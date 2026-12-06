//! Embedding encodings of the vec0 tables (`app/vectors.py`, constraint C2):
//! raw little-endian `float32` blobs. Reading also accepts JSON text arrays,
//! which `vector_from_stored` tolerates.

/// `vector_to_blob`: little-endian f32 bytes.
pub fn vector_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// A stored embedding column value.
#[derive(Debug, Clone, PartialEq)]
pub enum StoredVector<'a> {
    Blob(&'a [u8]),
    Text(&'a str),
}

/// `vector_from_stored`: a blob (trailing bytes that do not fill an f32 make
/// it invalid, as `np.frombuffer` would raise) or a JSON array of numbers;
/// nested arrays are flattened. `None` for undecodable or empty-shape values.
pub fn vector_from_stored(value: StoredVector<'_>) -> Option<Vec<f32>> {
    match value {
        StoredVector::Blob(bytes) => {
            let (chunks, rest) = bytes.as_chunks::<4>();
            if !rest.is_empty() {
                return None;
            }
            Some(chunks.iter().map(|c| f32::from_le_bytes(*c)).collect())
        }
        StoredVector::Text(text) => match serde_json::from_str(text).ok()? {
            serde_json::Value::Array(items) => {
                let mut out = Vec::new();
                flatten(&items, &mut out)?;
                Some(out)
            }
            // A bare number is a 0-d array: rejected.
            _ => None,
        },
    }
}

fn flatten(items: &[serde_json::Value], out: &mut Vec<f32>) -> Option<()> {
    for item in items {
        match item {
            serde_json::Value::Array(inner) => flatten(inner, out)?,
            other => out.push(other.as_f64()? as f32),
        }
    }
    Some(())
}

/// `distance_to_similarity`: L2 distance of unit vectors -> percent, 2 decimals.
pub fn distance_to_similarity(dist: f64) -> f64 {
    let similarity = (1.0 - (dist * dist) / 2.0) * 100.0;
    (similarity.clamp(0.0, 100.0) * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_round_trip() {
        let v = [0.5f32, -1.25, 3.0];
        let blob = vector_to_blob(&v);
        assert_eq!(blob.len(), 12);
        assert_eq!(&blob[..4], &0.5f32.to_le_bytes());
        assert_eq!(vector_from_stored(StoredVector::Blob(&blob)).unwrap(), v);
        assert_eq!(vector_from_stored(StoredVector::Blob(&blob[..5])), None);
    }

    #[test]
    fn json_text() {
        assert_eq!(
            vector_from_stored(StoredVector::Text("[1, 2.5, [3e0]]")).unwrap(),
            vec![1.0, 2.5, 3.0]
        );
        assert_eq!(vector_from_stored(StoredVector::Text("[1, \"x\"]")), None);
        assert_eq!(vector_from_stored(StoredVector::Text("3")), None);
        assert_eq!(vector_from_stored(StoredVector::Text("not json")), None);
    }

    #[test]
    fn similarity() {
        assert_eq!(distance_to_similarity(0.0), 100.0);
        assert_eq!(distance_to_similarity(2.0), 0.0);
        assert_eq!(distance_to_similarity(1.0), 50.0);
        assert_eq!(distance_to_similarity(0.123), 99.24);
    }
}
