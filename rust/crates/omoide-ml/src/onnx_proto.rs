//! Minimal ONNX protobuf reader: the names of a model's first graph nodes.
//!
//! InsightFace's `ArcFaceONNX` picks its input normalization from the names
//! of the first eight nodes (`onnx.load(...).graph.node[:8]`); `ort` exposes
//! no graph, so this walks `ModelProto.graph (7) → GraphProto.node (1) →
//! NodeProto.name (3)` and seeks past everything else (initializers can be
//! hundreds of MB).

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::MlError;

const MODEL_GRAPH: u64 = 7;
const GRAPH_NODE: u64 = 1;
const NODE_NAME: u64 = 3;

/// Names of the first `limit` nodes of the model's main graph, in file order.
pub fn first_node_names(path: &Path, limit: usize) -> Result<Vec<String>, MlError> {
    let io = |source| MlError::Io {
        path: path.to_path_buf(),
        source,
    };
    let bad = || MlError::Model(format!("{}: malformed ONNX protobuf", path.display()));
    let file = File::open(path).map_err(io)?;
    let end = file.metadata().map_err(io)?.len();
    let mut r = BufReader::with_capacity(1 << 16, file);
    let mut names = Vec::new();
    let mut pos = 0u64;
    while pos < end && names.len() < limit {
        let (field, wire) = read_key(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
        if field == MODEL_GRAPH && wire == 2 {
            let len = read_varint(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
            let graph_end = pos + len;
            while pos < graph_end && names.len() < limit {
                let (gfield, gwire) = read_key(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
                if gfield == GRAPH_NODE && gwire == 2 {
                    let nlen = read_varint(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
                    let mut node = vec![0u8; usize::try_from(nlen).map_err(|_| bad())?];
                    r.read_exact(&mut node).map_err(io)?;
                    pos += nlen;
                    names.push(node_name(&node).ok_or_else(bad)?);
                } else {
                    skip(&mut r, &mut pos, gwire).map_err(io)?.ok_or_else(bad)?;
                }
            }
            break;
        }
        skip(&mut r, &mut pos, wire).map_err(io)?.ok_or_else(bad)?;
    }
    Ok(names)
}

fn node_name(mut buf: &[u8]) -> Option<String> {
    let mut name = String::new();
    while !buf.is_empty() {
        let mut pos = 0u64;
        let (field, wire) = read_key(&mut buf, &mut pos).ok()??;
        if wire == 2 {
            let len = read_varint(&mut buf, &mut pos).ok()?? as usize;
            let (value, rest) = buf.split_at_checked(len)?;
            if field == NODE_NAME {
                name = String::from_utf8_lossy(value).into_owned();
            }
            buf = rest;
        } else {
            let size = match wire {
                0 => {
                    read_varint(&mut buf, &mut pos).ok()??;
                    0
                }
                1 => 8,
                5 => 4,
                _ => return None,
            };
            buf = buf.get(size..)?;
        }
    }
    Some(name)
}

fn read_varint(r: &mut impl Read, pos: &mut u64) -> std::io::Result<Option<u64>> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let mut byte = [0u8];
        if r.read(&mut byte)? == 0 {
            return Ok(None);
        }
        *pos += 1;
        value |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] & 0x80 == 0 {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

fn read_key(r: &mut impl Read, pos: &mut u64) -> std::io::Result<Option<(u64, u8)>> {
    Ok(read_varint(r, pos)?.map(|key| (key >> 3, (key & 7) as u8)))
}

fn skip<R: Read + Seek>(r: &mut R, pos: &mut u64, wire: u8) -> std::io::Result<Option<()>> {
    let len = match wire {
        0 => return Ok(read_varint(r, pos)?.map(|_| ())),
        1 => 8,
        2 => match read_varint(r, pos)? {
            Some(len) => len,
            None => return Ok(None),
        },
        5 => 4,
        _ => return Ok(None),
    };
    r.seek(SeekFrom::Current(i64::try_from(len).unwrap_or(i64::MAX)))?;
    *pos += len;
    Ok(Some(()))
}
