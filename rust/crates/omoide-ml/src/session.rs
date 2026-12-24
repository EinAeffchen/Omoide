//! ONNX Runtime sessions on the best available execution provider
//! (PLAN.md §5.1): a port of `app/accelerators.py::resolve_onnx_providers` and
//! `create_onnx_session`.
//!
//! - `prefer_gpu`: TensorRT → CUDA → ROCm → MIGraphX → DirectML → CoreML, each
//!   only when the linked ONNX Runtime has it, then CPU (Python's
//!   `get_available_providers()` filter and priority, except that TensorRT
//!   comes first: ONNX Runtime gives each node to the first provider that
//!   takes it, so behind CUDA TensorRT would get nothing; PLAN.md §16 F75).
//! - TensorRT (fp32): engine + timing cache in `<model dir>/tensorrt/`,
//!   optimization profiles from [`SessionOptions`]; a model whose dynamic
//!   dimensions aren't covered runs without TensorRT.
//! - DirectML: no memory patterns, sequential execution; not combined with
//!   TensorRT or CUDA in one session.
//! - Windows: TensorRT needs NVIDIA libraries the desktop app doesn't ship, so
//!   it is only offered when those are on `PATH` and the GPU fits (F372).
//! - A failing GPU session is retried without TensorRT, then falls back to a
//!   CPU session, with a warning each time.
//! - Always loads from a file path, so external weight files next to
//!   `model.onnx` (ViT-H-14, > 2 GB) resolve.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider, ExecutionProviderDispatch};
use ort::session::Session;
use ort::session::builder::{AutoDevicePolicy, SessionBuilder};
use ort::value::{TensorElementType, ValueType};

use crate::MlError;
use crate::onnx_proto;

/// Input shapes a session will run, for providers that build per shape
/// (TensorRT optimization profiles). Ignored by the others.
///
/// A dynamic axis without a range: axis 0 is the batch, run with 1 (every
/// caller does); any other leaves the model without TensorRT.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionOptions {
    pub dims: Vec<DimRange>,
}

/// The sizes one dynamic axis takes (TensorRT optimizes for `max`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimRange {
    /// Input name; `None` for every input.
    pub input: Option<String>,
    pub axis: usize,
    pub min: i64,
    pub max: i64,
}

impl SessionOptions {
    /// Adds the range `min..=max` for `axis` of `input` (`None`: all inputs).
    pub fn with_dim(mut self, input: Option<&str>, axis: usize, min: i64, max: i64) -> Self {
        self.dims.push(DimRange {
            input: input.map(str::to_owned),
            axis,
            min,
            max,
        });
        self
    }

    fn range(&self, input: &str, axis: usize) -> Option<(i64, i64)> {
        self.dims
            .iter()
            .find(|d| d.axis == axis && d.input.as_deref().is_none_or(|n| n == input))
            .map(|d| (d.min, d.max))
    }
}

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
        // Configured per model in `build` (`tensorrt_dispatch`).
        #[cfg(feature = "tensorrt")]
        GpuProvider {
            name: ep::TensorRT::NAME,
            available: ep::TensorRT::is_available,
            dispatch: || ep::TensorRT::default().build(),
        },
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

/// Whether this PC can use a provider its ONNX Runtime has. TensorRT is
/// installed by the user on Windows; the GPU image brings it.
fn usable(name: &str) -> bool {
    #[cfg(all(windows, feature = "tensorrt"))]
    if name == TENSORRT_PROVIDER
        && let Err(reason) = crate::nvidia::check_tensorrt()
    {
        tracing::info!("Not using TensorRT, {reason}");
        return false;
    }
    let _ = name;
    true
}

/// The GPU providers the linked ONNX Runtime has, usable on this PC or not.
pub fn runtime_gpu_providers() -> Vec<&'static str> {
    gpu_priority()
        .iter()
        .filter(|p| (p.available)().unwrap_or(false))
        .map(|p| p.name)
        .collect()
}

/// ONNX Runtime's name for DirectML (needs sequential execution).
const DIRECTML: &str = "DmlExecutionProvider";

/// ONNX Runtime's name for TensorRT (configured per model).
pub const TENSORRT_PROVIDER: &str = "TensorrtExecutionProvider";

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
            let mut providers = runtime_gpu_providers();
            providers.retain(|name| usable(name));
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

/// TensorRT optimization profiles (`trt_profile_{min,opt,max}_shapes`) for
/// the model's dynamic inputs, or why TensorRT can't cover them. `None` when
/// every input is static.
#[cfg_attr(not(feature = "tensorrt"), allow(dead_code))]
fn tensorrt_profiles(
    model_path: &Path,
    options: &SessionOptions,
) -> Result<Option<[String; 3]>, String> {
    let inputs = onnx_proto::graph_inputs(model_path).map_err(|e| e.to_string())?;
    profiles_for(&inputs, options)
}

fn profiles_for(
    inputs: &[onnx_proto::GraphInput],
    options: &SessionOptions,
) -> Result<Option<[String; 3]>, String> {
    let (mut min, mut max) = (Vec::new(), Vec::new());
    for input in inputs.iter().filter(|i| i.dims.iter().any(Option::is_none)) {
        let (mut lo, mut hi) = (Vec::new(), Vec::new());
        for (axis, dim) in input.dims.iter().enumerate() {
            let (a, b) = match (dim, options.range(&input.name, axis)) {
                (Some(n), _) => (*n, *n),
                (None, Some(range)) => range,
                (None, None) if axis == 0 => (1, 1),
                (None, None) => {
                    return Err(format!("no size for axis {axis} of input '{}'", input.name));
                }
            };
            lo.push(a.to_string());
            hi.push(b.to_string());
        }
        min.push(format!("{}:{}", input.name, lo.join("x")));
        max.push(format!("{}:{}", input.name, hi.join("x")));
    }
    if min.is_empty() {
        return Ok(None);
    }
    let (min, max) = (min.join(","), max.join(","));
    Ok(Some([min, max.clone(), max]))
}

/// The TensorRT provider for one model, or why it is skipped.
#[cfg(not(feature = "tensorrt"))]
fn tensorrt_dispatch(
    _model_path: &Path,
    _options: &SessionOptions,
) -> Result<ExecutionProviderDispatch, String> {
    Err("this build has no TensorRT".into())
}

#[cfg(feature = "tensorrt")]
fn tensorrt_dispatch(
    model_path: &Path,
    options: &SessionOptions,
) -> Result<ExecutionProviderDispatch, String> {
    let profiles = tensorrt_profiles(model_path, options)?;
    let fp16 = std::env::var("OMOIDE_TENSORRT_FP16")
        .is_ok_and(|value| value == "1" || value.trim().eq_ignore_ascii_case("true"));
    let mut trt = ep::TensorRT::default().with_fp16(fp16);
    if let Some([min, opt, max]) = &profiles {
        trt = trt
            .with_profile_min_shapes(min)
            .with_profile_opt_shapes(opt)
            .with_profile_max_shapes(max);
    }
    let mut cache = model_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("tensorrt");
    if fp16 {
        cache.push("fp16");
    }
    match std::fs::create_dir_all(&cache) {
        Ok(()) => {
            let cache = cache.to_string_lossy().into_owned();
            // The prefix keeps models sharing a directory (buffalo_l) and
            // different batch ranges apart.
            let stem = model_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let prefix = match &profiles {
                Some([_, _, max]) => format!("{stem}_{:016x}", fnv1a(max.as_bytes())),
                None => stem,
            };
            trt = trt
                .with_engine_cache(true)
                .with_engine_cache_path(&cache)
                .with_engine_cache_prefix(prefix)
                .with_timing_cache(true)
                .with_timing_cache_path(&cache);
        }
        Err(err) => tracing::warn!(
            "TensorRT engine cache disabled ({}: {err}); engines are rebuilt on every load",
            cache.display()
        ),
    }
    Ok(trt.build())
}

/// Builds a session on `providers`. Each GPU provider is registered on its
/// own; one that fails to register is skipped with a warning, like ONNX
/// Runtime's Python API does (e.g. TensorRT libraries missing from a CUDA
/// image). Returns the session and the providers actually registered.
fn build(
    model_path: &Path,
    providers: &[&'static str],
    options: &SessionOptions,
) -> Result<(Session, Vec<&'static str>), MlError> {
    // Only the providers registered below may run. `ort` otherwise lets ONNX
    // Runtime pick by itself, which adds CoreML on macOS even with the GPU setting off.
    let mut builder: SessionBuilder = Session::builder(environment()?)?
        .with_auto_device(AutoDevicePolicy::PreferCPU)
        .map_err(ort::Error::from)?;
    if providers == [CPU_PROVIDER] {
        // Several models stay resident while the same task thread decodes and
        // resizes photos. Idle inference workers should sleep instead of
        // competing with that image preparation on the CPU.
        builder = builder
            .with_intra_op_spinning(false)
            .map_err(ort::Error::from)?
            .with_inter_op_spinning(false)
            .map_err(ort::Error::from)?;
    }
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
        // DirectML is the fallback for sessions no NVIDIA provider takes.
        if provider.name == DIRECTML && !registered.is_empty() {
            continue;
        }
        let dispatch: ExecutionProviderDispatch = if provider.name == TENSORRT_PROVIDER {
            match tensorrt_dispatch(model_path, options) {
                Ok(dispatch) => dispatch,
                Err(reason) => {
                    tracing::info!("{}: not using TensorRT ({reason})", file_name(model_path));
                    continue;
                }
            }
        } else {
            (provider.dispatch)()
        };
        match dispatch.register(&mut builder) {
            Ok(()) => registered.push(provider.name),
            Err(err) => tracing::warn!("{} unavailable: {err}", provider.name),
        }
    }
    registered.push(CPU_PROVIDER);
    let session = builder.commit_from_file(model_path)?;
    Ok((session, registered))
}

/// `create_onnx_session(model_path, prefer_gpu)` for a model with static
/// input shapes (or batch 1); see [`create_session_with`].
pub fn create_session(model_path: &Path, prefer_gpu: bool) -> Result<OnnxSession, MlError> {
    create_session_with(model_path, prefer_gpu, &SessionOptions::default())
}

/// `create_onnx_session(model_path, prefer_gpu)` with the input shapes the
/// caller will run (TensorRT profiles).
pub fn create_session_with(
    model_path: &Path,
    prefer_gpu: bool,
    options: &SessionOptions,
) -> Result<OnnxSession, MlError> {
    if !model_path.is_file() {
        return Err(MlError::MissingFile(model_path.to_path_buf()));
    }
    let (requested, uses_gpu) = resolve_providers(prefer_gpu);
    let built = match build(model_path, &requested, options) {
        Err(err) if requested.contains(&TENSORRT_PROVIDER) => {
            tracing::warn!(
                "GPU session for {} failed ({err}); retrying without TensorRT",
                file_name(model_path)
            );
            let rest: Vec<_> = requested
                .iter()
                .copied()
                .filter(|p| *p != TENSORRT_PROVIDER)
                .collect();
            build(model_path, &rest, options)
        }
        built => built,
    };
    let (session, providers) = match built {
        Ok(built) => built,
        Err(err) if uses_gpu => {
            tracing::warn!(
                "GPU session for {} failed ({err}); falling back to CPU",
                file_name(model_path)
            );
            build(model_path, &[CPU_PROVIDER], options)?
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

/// FNV-1a: a stable short tag for a profile in cache file names.
#[cfg_attr(not(feature = "tensorrt"), allow(dead_code))]
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use onnx_proto::GraphInput;

    fn input(name: &str, dims: &[Option<i64>]) -> GraphInput {
        GraphInput {
            name: name.into(),
            dims: dims.to_vec(),
        }
    }

    #[test]
    fn static_inputs_need_no_profile() {
        let inputs = [input("image", &[Some(1), Some(3), Some(224), Some(224)])];
        assert_eq!(profiles_for(&inputs, &SessionOptions::default()), Ok(None));
    }

    #[test]
    fn dynamic_batch_defaults_to_one() {
        let inputs = [input("input.1", &[None, Some(3), Some(112), Some(112)])];
        let [min, opt, max] = profiles_for(&inputs, &SessionOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(min, "input.1:1x3x112x112");
        assert_eq!(opt, min);
        assert_eq!(max, min);
    }

    #[test]
    fn ranges_per_input_and_for_all() {
        let inputs = [
            input("pixel_values", &[None, Some(3), Some(384), Some(384)]),
            input("label_embed", &[None, Some(512)]),
        ];
        let options = SessionOptions::default().with_dim(Some("label_embed"), 0, 1, 4585);
        let [min, opt, max] = profiles_for(&inputs, &options).unwrap().unwrap();
        assert_eq!(min, "pixel_values:1x3x384x384,label_embed:1x512");
        assert_eq!(opt, "pixel_values:1x3x384x384,label_embed:4585x512");
        assert_eq!(max, opt);

        let scrfd = [input("input.1", &[Some(1), Some(3), None, None])];
        let options = SessionOptions::default()
            .with_dim(None, 2, 640, 640)
            .with_dim(None, 3, 480, 480);
        let [min, _, _] = profiles_for(&scrfd, &options).unwrap().unwrap();
        assert_eq!(min, "input.1:1x3x640x480");
    }

    #[test]
    fn uncovered_axis_skips_tensorrt() {
        let inputs = [input("input.1", &[Some(1), Some(3), None, None])];
        assert!(profiles_for(&inputs, &SessionOptions::default()).is_err());
    }

    /// CoreML writes a converted copy of the model, named after the process,
    /// to the temp folder for every session it takes part in.
    #[cfg(target_os = "macos")]
    #[test]
    fn cpu_session_does_not_use_coreml() {
        // One Relu on a float x[4].
        const RELU: &[u8] =
            b"\x08\x08\x42\x02\x10\x0d\x3a\x33\x0a\x0c\x0a\x01x\x12\x01y\x22\x04Relu\
            \x12\x01g\x5a\x0f\x0a\x01x\x12\x0a\x0a\x08\x08\x01\x12\x04\x0a\x02\x08\x04\
            \x62\x0f\x0a\x01y\x12\x0a\x0a\x08\x08\x01\x12\x04\x0a\x02\x08\x04";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relu.onnx");
        std::fs::write(&path, RELU).unwrap();

        let _session = create_session(&path, false).unwrap();

        // CoreML ignores TMPDIR, `std::env::temp_dir` does not.
        let temp = std::process::Command::new("getconf")
            .arg("DARWIN_USER_TEMP_DIR")
            .output()
            .unwrap();
        let temp = String::from_utf8(temp.stdout).unwrap();
        let ours = format!("-{}-", std::process::id());
        let copied = std::fs::read_dir(temp.trim()).unwrap().any(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.starts_with("onnxruntime-") && name.contains(&ours)
        });
        assert!(!copied, "CoreML converted the model");
    }
}
