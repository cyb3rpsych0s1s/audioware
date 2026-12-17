//! Benchmark the pool-free part of banks initialization:
//! reading, parsing and validating (decoding) manifests' audio.
//!
//! [Banks::new](audioware_bank::Banks::new) itself cannot run outside the game,
//! since it registers names in the game's `CNamePool`.
//!
//! Point `AUDIOWARE_BENCH_MODS` to a folder containing mod folders,
//! either as an environment variable or in the workspace `.env`
//! (defaults to the `mods` folder of the default Steam installation).
//!
//! `sequential` runs the exact same code on a single thread,
//! which is what initialization used to cost before being parallelized.

use std::{path::PathBuf, time::Duration};

use audioware_bank::prepare::prepare_mods;
use audioware_manifest::Mod;
use criterion::{Criterion, criterion_group, criterion_main};

const DEFAULT_MODS: &str = r"C:\Program Files (x86)\Steam\steamapps\common\Cyberpunk 2077\mods";

fn mods() -> Option<Vec<Mod>> {
    // an already set environment variable takes precedence over `.env`
    let _ = dotenvy::dotenv();
    let root = std::env::var_os("AUDIOWARE_BENCH_MODS")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_MODS));
    let mut mods = std::fs::read_dir(&root)
        .ok()?
        .filter_map(Result::ok)
        .map(|x| x.path())
        .filter(|x| x.is_dir())
        .map(Mod::at)
        .collect::<Vec<_>>();
    mods.sort();
    (!mods.is_empty()).then_some(mods)
}

fn prepare(c: &mut Criterion) {
    let Some(mods) = mods() else {
        eprintln!("no mods found: set AUDIOWARE_BENCH_MODS to a folder containing mod folders");
        return;
    };
    let single = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("single-threaded pool");

    let mut group = c.benchmark_group("prepare");
    group.sample_size(20);
    group.measurement_time(Duration::from_secs(10));
    group.bench_function("sequential", |b| {
        b.iter(|| single.install(|| prepare_mods(&mods)))
    });
    group.bench_function("parallel", |b| b.iter(|| prepare_mods(&mods)));
    group.finish();
}

criterion_group!(benches, prepare);
criterion_main!(benches);
