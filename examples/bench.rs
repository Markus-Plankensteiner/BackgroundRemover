//! Loads one model and runs it with empty input: `bench <model.onnx> [gpu|cpu] [name=size ...] [opt=0|1|2] [profile=file] [setting:value ...]`

use background_remover::vram;
use ort::{ep, session::{Session, builder::GraphOptimizationLevel}, value::{DynValue, Tensor, TensorElementType, ValueType}};
use std::time::Instant;

fn open(env: &ort::environment::Environment, file: &str, gpu: bool, dims: &[String]) -> ort::Result<Session> {
    let level = match dims.iter().find_map(|d| d.strip_prefix("opt=")) {
        Some("0") => GraphOptimizationLevel::Disable,
        Some("1") => GraphOptimizationLevel::Level1,
        Some("2") => GraphOptimizationLevel::Level2,
        _ => GraphOptimizationLevel::All,
    };
    let mut b = Session::builder(env)?
        .with_optimization_level(level)?
        .with_memory_pattern(false)?
        .with_parallel_execution(false)?;
    for a in dims {
        if a.starts_with("opt=") {
            continue;
        }
        if let Some(file) = a.strip_prefix("profile=") {
            b = b.with_profiling(file)?;
            continue;
        }
        if let Some((k, v)) = a.split_once(':') {
            b = b.with_config_entry(k, v)?;
            continue;
        }
        let (k, v) = a.split_once('=').unwrap();
        b = b.with_dimension_override(k, v.parse().unwrap())?;
    }
    if gpu {
        b = b.with_execution_providers([ep::DirectML::default()
            .with_performance_preference(ep::directml::PerformancePreference::HighPerformance)
            .build()
            .error_on_failure()])?;
    }
    b.commit_from_file(file)
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let gpu = args.get(1).map(|a| a != "cpu").unwrap_or(true);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime");
    let env = ort::init_from(dir.join("onnxruntime.dll")).map_err(|e| anyhow::anyhow!("{e}"))?.with_telemetry(false).build()?;
    let peak = vram::Peak::start();
    let t = Instant::now();
    let mut s = open(&env, &args[0], gpu, &args[2.min(args.len())..])?;
    println!("load {:?}, {:.0} MB", t.elapsed(), vram::current() as f64 / 1e6);
    let mut feed: Vec<(String, DynValue)> = vec![];
    for i in s.inputs() {
        if let ValueType::Tensor { ty, shape, .. } = i.dtype() {
            let dims: Vec<usize> = shape.iter().map(|d| if *d < 1 { 1 } else { *d as usize }).collect();
            let n: usize = dims.iter().product();
            let v = match ty {
                TensorElementType::Float32 => Tensor::from_array((dims, vec![0.1f32; n]))?.into_dyn(),
                TensorElementType::Float16 => Tensor::from_array((dims, vec![half::f16::from_f32(0.1); n]))?.into_dyn(),
                TensorElementType::Int64 => Tensor::from_array((dims, vec![1i64; n]))?.into_dyn(),
                TensorElementType::Int32 => Tensor::from_array((dims, vec![1i32; n]))?.into_dyn(),
                TensorElementType::Bool => Tensor::from_array((dims, vec![true; n]))?.into_dyn(),
                t => anyhow::bail!("input type {t:?}"),
            };
            feed.push((i.name().to_string(), v));
        }
    }
    for n in 0..2 {
        let t = Instant::now();
        let out = s.run(feed.iter().map(|(k, v)| (k.as_str(), v)).collect::<Vec<_>>())?;
        let first = out[0].dtype().tensor_shape().cloned();
        println!("run {n}: {:?}, {:.0} MB, {:?}", t.elapsed(), vram::current() as f64 / 1e6, first);
    }
    println!("peak {:.0} MB", peak.finish() as f64 / 1e6);
    drop(s);
    println!("after unloading {:.0} MB", vram::current() as f64 / 1e6);
    Ok(())
}
