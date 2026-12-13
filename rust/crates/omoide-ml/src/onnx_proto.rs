//! Minimal ONNX protobuf reader: the names of a model's first graph nodes
//! and its graph inputs.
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
const GRAPH_INPUT: u64 = 11;

/// Check the model envelope and, when requested, the external initializers.
/// Internal tensor data is skipped without reading the weights into memory.
pub(crate) fn model_files_valid(path: &Path, external: bool) -> bool {
    inspect_model(path, external).unwrap_or(false)
}

fn inspect_model(path: &Path, external: bool) -> std::io::Result<bool> {
    let file = File::open(path)?;
    let end = file.metadata()?.len();
    let mut reader = BufReader::new(file);
    let mut pos = 0;
    while pos < end {
        let Some((field, wire)) = read_key(&mut reader, &mut pos)? else {
            return Ok(false);
        };
        if field != MODEL_GRAPH || wire != 2 {
            if skip(&mut reader, &mut pos, wire)?.is_none() {
                return Ok(false);
            }
            continue;
        }
        let Some(graph_end) = message_end(&mut reader, &mut pos, end)? else {
            return Ok(false);
        };
        return if external {
            check_initializers(
                &mut reader,
                &mut pos,
                graph_end,
                path.parent().unwrap_or(Path::new(".")),
            )
        } else {
            Ok(graph_end > pos)
        };
    }
    Ok(false)
}

fn message_end(r: &mut impl Read, pos: &mut u64, end: u64) -> std::io::Result<Option<u64>> {
    let len = read_varint(r, pos)?;
    Ok(len
        .and_then(|len| pos.checked_add(len))
        .filter(|&p| p <= end))
}

fn check_initializers(
    r: &mut (impl Read + Seek),
    pos: &mut u64,
    end: u64,
    dir: &Path,
) -> std::io::Result<bool> {
    while *pos < end {
        let Some((field, wire)) = read_key(r, pos)? else {
            return Ok(false);
        };
        if field == 5 && wire == 2 {
            let Some(tensor_end) = message_end(r, pos, end)? else {
                return Ok(false);
            };
            if !check_external_tensor(r, pos, tensor_end, dir)? {
                return Ok(false);
            }
        } else if skip(r, pos, wire)?.is_none() {
            return Ok(false);
        }
    }
    Ok(*pos == end)
}

fn check_external_tensor(
    r: &mut (impl Read + Seek),
    pos: &mut u64,
    end: u64,
    dir: &Path,
) -> std::io::Result<bool> {
    let mut location = None;
    let mut offset = 0u64;
    let mut length = None;
    while *pos < end {
        let Some((field, wire)) = read_key(r, pos)? else {
            return Ok(false);
        };
        if field == 13 && wire == 2 {
            let Some(entry_end) = message_end(r, pos, end)? else {
                return Ok(false);
            };
            let Ok(len) = usize::try_from(entry_end - *pos) else {
                return Ok(false);
            };
            if len > 8192 {
                return Ok(false);
            }
            let mut entry = vec![0; len];
            r.read_exact(&mut entry)?;
            *pos = entry_end;
            if let Some(entries) = fields(&entry)
                && let [(1, Field::Bytes(key)), (2, Field::Bytes(value))] = entries.as_slice()
                && let Ok(value) = std::str::from_utf8(value)
            {
                match *key {
                    b"location" => location = Some(value.to_owned()),
                    b"offset" => match value.parse() {
                        Ok(value) => offset = value,
                        Err(_) => return Ok(false),
                    },
                    b"length" => length = value.parse::<u64>().ok(),
                    _ => {}
                }
            }
        } else if skip(r, pos, wire)?.is_none() {
            return Ok(false);
        }
    }
    Ok(*pos == end
        && location.is_none_or(|location| {
            let relative = Path::new(&location);
            relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
                && crate::download::file_size(&dir.join(relative)).is_some_and(|size| {
                    length.map_or(offset < size, |length| {
                        offset.checked_add(length).is_some_and(|end| end <= size)
                    })
                })
        }))
}

/// A graph input: its name and dimensions (`None` for a symbolic or unset
/// dimension).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphInput {
    pub name: String,
    pub dims: Vec<Option<i64>>,
}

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

/// The main graph's inputs (`GraphProto.input`), in file order. Models from
/// IR < 4 also list their initializers here; those have static dimensions.
pub fn graph_inputs(path: &Path) -> Result<Vec<GraphInput>, MlError> {
    let io = |source| MlError::Io {
        path: path.to_path_buf(),
        source,
    };
    let bad = || MlError::Model(format!("{}: malformed ONNX protobuf", path.display()));
    let file = File::open(path).map_err(io)?;
    let end = file.metadata().map_err(io)?.len();
    let mut r = BufReader::with_capacity(1 << 16, file);
    let mut inputs = Vec::new();
    let mut pos = 0u64;
    while pos < end {
        let (field, wire) = read_key(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
        if field == MODEL_GRAPH && wire == 2 {
            let len = read_varint(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
            let graph_end = pos + len;
            while pos < graph_end {
                let (gfield, gwire) = read_key(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
                if gfield == GRAPH_INPUT && gwire == 2 {
                    let ilen = read_varint(&mut r, &mut pos).map_err(io)?.ok_or_else(bad)?;
                    let mut info = vec![0u8; usize::try_from(ilen).map_err(|_| bad())?];
                    r.read_exact(&mut info).map_err(io)?;
                    pos += ilen;
                    inputs.push(value_info(&info).ok_or_else(bad)?);
                } else {
                    skip(&mut r, &mut pos, gwire).map_err(io)?.ok_or_else(bad)?;
                }
            }
            break;
        }
        skip(&mut r, &mut pos, wire).map_err(io)?.ok_or_else(bad)?;
    }
    Ok(inputs)
}

/// A protobuf field: varint or length-delimited payload (fixed-size fields
/// are skipped).
enum Field<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

/// The fields of one protobuf message, or `None` when it is malformed.
fn fields(mut buf: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let mut pos = 0u64;
        let (field, wire) = read_key(&mut buf, &mut pos).ok()??;
        let value = match wire {
            0 => Field::Varint(read_varint(&mut buf, &mut pos).ok()??),
            2 => {
                let len = usize::try_from(read_varint(&mut buf, &mut pos).ok()??).ok()?;
                let (value, rest) = buf.split_at_checked(len)?;
                buf = rest;
                Field::Bytes(value)
            }
            1 | 5 => {
                buf = buf.get(if wire == 1 { 8 } else { 4 }..)?;
                Field::Fixed
            }
            _ => return None,
        };
        out.push((field, value));
    }
    Some(out)
}

fn submessages(buf: &[u8], field: u64) -> Option<Vec<&[u8]>> {
    Some(
        fields(buf)?
            .into_iter()
            .filter_map(|(f, v)| match v {
                Field::Bytes(b) if f == field => Some(b),
                _ => None,
            })
            .collect(),
    )
}

/// `ValueInfoProto { name = 1; type = 2 }`, `TypeProto { tensor_type = 1 }`,
/// `Tensor { shape = 2 }`, `TensorShapeProto { dim = 1 }`,
/// `Dimension { dim_value = 1; dim_param = 2 }`.
fn value_info(buf: &[u8]) -> Option<GraphInput> {
    let mut name = String::new();
    let mut dims = Vec::new();
    for (field, value) in fields(buf)? {
        match (field, value) {
            (1, Field::Bytes(b)) => name = String::from_utf8_lossy(b).into_owned(),
            (2, Field::Bytes(ty)) => {
                for tensor in submessages(ty, 1)? {
                    for shape in submessages(tensor, 2)? {
                        for dim in submessages(shape, 1)? {
                            let value = fields(dim)?.into_iter().find_map(|(f, v)| match v {
                                Field::Varint(n) if f == 1 => i64::try_from(n).ok(),
                                _ => None,
                            });
                            dims.push(value.filter(|&n| n > 0));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Some(GraphInput { name, dims })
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
