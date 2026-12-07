//! Measure one release-mode code generation, including parsing and validation.

use std::{env, hint::black_box, time::Instant};

use oca_codegen::{generate_from_path, pdu_budget, resolve};
use oca_factory::DeviceSpec;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args().nth(1).ok_or("usage: measure_codegen YAML")?;
    let start = Instant::now();
    let source = black_box(generate_from_path(&path)?);
    let elapsed = start.elapsed().as_micros();
    let spec = DeviceSpec::from_path(&path)?;
    let count = spec.object_count();
    let buffers = resolve(count, &spec.buffers)?;
    println!(
        "codegen-us={elapsed} source-bytes={} objects={count} session={} device={} pdu-budget={} buffer-ram={}",
        source.len(),
        buffers.session,
        buffers.device,
        pdu_budget(buffers.session),
        8 * buffers.session + buffers.device,
    );
    Ok(())
}
