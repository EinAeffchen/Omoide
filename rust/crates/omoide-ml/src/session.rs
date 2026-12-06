//! ONNX Runtime sessions on the best available execution provider
//! (PLAN.md §5.1): a port of `app/accelerators.py::resolve_onnx_providers` and
//! `create_onnx_session`.
//!
//! - `prefer_gpu`: CUDA → ROCm → TensorRT → MIGraphX → DirectML → CoreML, each
//!   only when the linked ONNX Runtime has it, then CPU (Python's
//!   `get_available_providers()` filter and priority).
//! - DirectML: no memory patterns, sequential execution.
//! - A failing GPU session falls back to a CPU session with a warning.
//! - Always loads from a file path, so external weight files next to
//!   `model.onnx` (ViT-H-14, > 2 GB) resolve.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider, ExecutionProviderDispatch};
use ort::session::Session;
use ort::session::builder::SessionBuilder;
use ort::value::{TensorElementType, ValueType};

use crate::MlError;

/// One GPU candidate: ONNX Runtime's provider name, the build check and the
/// dispatch to register it.
struct GpuProvider {
    name: &'static str,
    available: fn() -> ort::Result<bool>,
    dispatch: fn() -> ExecutionProviderDispatch,
}

/// Python's `gpu_priority`, limited to the providers this build links (the
/// crate features; Python's `DirectMLExecutionProvider` alias never matched
/// anything, ONNX Runtime calls DirectML `DmlExecutionProvider`).
fn gpu_priority() -> Vec<GpuProvider> {
    vec![
        #[cfg(feature = "cuda")]
        GpuProvider {
            name: ep::CUDA::NAME,
            available: ep::CUDA::is_available,
            dispatch: || ep::CUDA::default().build(),
        },
        #[cfg(feature = "rocm")]
        GpuProvider {
            name: ep::ROCm::NAME,
            available: ep::ROCm::is_available,
            dispatch: || ep::ROCm::default().build(),
        },
        #[cfg(feature = "tensorrt")]
        GpuProvider {
            name: ep::TensorRT::NAME,
            available: ep::TensorRT::is_available,
            dispatch: || ep::TensorRT::default().build(),
        },
        #[cfg(feature = "migraphx")]
        GpuProvider {
            name: ep::MIGraphX::NAME,
            available: ep::MIGraphX::is_available,
            dispatch: || ep::MIGraphX::default().build(),
        },
        #[cfg(feature = "directml")]
        GpuProvider {
            name: ep::DirectML::NAME,
            available: ep::DirectML::is_available,
            dispatch: || ep::DirectML::default().build(),
        },
        #[cfg(feature = "coreml")]
        GpuProvider {
            name: ep::CoreML::NAME,
            available: ep::CoreML::is_available,
            dispatch: || ep::CoreML::default().build(),
        },
    ]
}

/// ONNX Runtime's name for DirectML (needs sequential execution).
const DIRECTML: &str = "DmlExecutionProvider";

pub const CPU_PROVIDER: &str = ep::CPU::NAME;

/// The process-wide ONNX Runtime environment.
pub fn environment() -> Result<&'static Environment, MlError> {
    static ENV: OnceLock<Environment> = OnceLock::new();
    if let Some(env) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init().with_name("omoide").build()?;
    Ok(ENV.get_or_init(|| env))
}

/// `resolve_onnx_providers(prefer_gpu)`: the provider names to request and
/// whether any of them is a GPU. Cached per argument like Python's
/// `lru_cache`.
pub fn resolve_providers(prefer_gpu: bool) -> (Vec<&'static str>, bool) {
    static CACHE: [OnceLock<(Vec<&'static str>, bool)>; 2] = [OnceLock::new(), OnceLock::new()];
    CACHE[usize::from(prefer_gpu)]
        .get_or_init(|| {
            if !prefer_gpu {
                return (vec![CPU_PROVIDER], false);
            }
            let mut providers: Vec<&'static str> = gpu_priority()
                .iter()
                .filter(|p| (p.available)().unwrap_or(false))
                .map(|p| p.name)
                .collect();
            let uses_gpu = !providers.is_empty();
            providers.push(CPU_PROVIDER);
            (providers, uses_gpu)
        })
        .clone()
}

/// An input or output of a model.
#[derive(Debug, Clone, PartialEq)]
pub struct TensorMeta {
    pub name: String,
    /// `-1` for dynamic dimensions.
    pub shape: Vec<i64>,
    pub elem_type: Option<TensorElementType>,
}

/// A loaded model plus the providers it runs on.
#[derive(Debug)]
pub struct OnnxSession {
    pub session: Session,
    providers: Vec<&'static str>,
    path: PathBuf,
}

impl OnnxSession {
    /// The providers the session was created with (GPU first, CPU last).
    pub fn providers(&self) -> &[&'static str] {
        &self.providers
    }

    pub fn uses_gpu(&self) -> bool {
        self.providers.iter().any(|p| *p != CPU_PROVIDER)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn inputs(&self) -> Vec<TensorMeta> {
        self.session
            .inputs()
            .iter()
            .map(|o| meta(o.name(), o.dtype()))
            .collect()
    }

    pub fn outputs(&self) -> Vec<TensorMeta> {
        self.session
            .outputs()
            .iter()
            .map(|o| meta(o.name(), o.dtype()))
            .collect()
    }

    /// The first input (CLIP/SCRFD/ArcFace/RAM++ all have one image input).
    pub fn input_meta(&self) -> Option<TensorMeta> {
        self.inputs().into_iter().next()
    }
}

fn meta(name: &str, dtype: &ValueType) -> TensorMeta {
    match dtype {
        ValueType::Tensor { ty, shape, .. } => TensorMeta {
            name: name.to_owned(),
            shape: shape.iter().copied().collect(),
            elem_type: Some(*ty),
        },
        _ => TensorMeta {
            name: name.to_owned(),
            shape: Vec::new(),
            elem_type: None,
        },
    }
}

/// Builds a session on `providers`. Each GPU provider is registered on its
/// own; one that fails to register is skipped with a warning, like ONNX
/// Runtime's Python API does (e.g. TensorRT libraries missing from a CUDA
/// image). Returns the session and the providers actually registered.
fn build(
    model_path: &Path,
    providers: &[&'static str],
) -> Result<(Session, Vec<&'static str>), MlError> {
    let mut builder: SessionBuilder = Session::builder(environment()?)?;
    if providers.contains(&DIRECTML) {
        builder = builder
            .with_memory_pattern(false)
            .map_err(ort::Error::from)?
            .with_parallel_execution(false)
            .map_err(ort::Error::from)?;
    }
    let mut registered = Vec::new();
    for provider in gpu_priority() {
        if !providers.contains(&provider.name) {
            continue;
        }
        let dispatch: ExecutionProviderDispatch = (provider.dispatch)();
        match dispatch.register(&mut builder) {
            Ok(()) => registered.push(provider.name),
            Err(err) => tracing::warn!("{} unavailable: {err}", provider.name),
        }
    }
    registered.push(CPU_PROVIDER);
    let session = builder.commit_from_file(model_path)?;
    Ok((session, registered))
}

/// `create_onnx_session(model_path, prefer_gpu)`.
pub fn create_session(model_path: &Path, prefer_gpu: bool) -> Result<OnnxSession, MlError> {
    if !model_path.is_file() {
        return Err(MlError::MissingFile(model_path.to_path_buf()));
    }
    let (requested, uses_gpu) = resolve_providers(prefer_gpu);
    let (session, providers) = match build(model_path, &requested) {
        Ok(built) => built,
        Err(err) if uses_gpu => {
            tracing::warn!(
                "GPU session for {} failed ({err}); falling back to CPU",
                file_name(model_path)
            );
            build(model_path, &[CPU_PROVIDER])?
        }
        Err(err) => return Err(err),
    };
    tracing::info!(
        "Loaded {}/{} with providers [{}]",
        model_path.parent().map(file_name).unwrap_or_default(),
        file_name(model_path),
        providers
            .iter()
            .map(|p| format!("'{p}'"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(OnnxSession {
        session,
        providers,
        path: model_path.to_path_buf(),
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
