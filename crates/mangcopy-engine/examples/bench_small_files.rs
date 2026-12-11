//! Benchmark: many small files, sequential vs parallel worker pool.
//!
//! Run: cargo run --release -p mangcopy-engine --example bench_small_files
//!
//! Generates 2000 files x 64 KiB in nested dirs under the system temp
//! dir, then copies the tree with parallel_small_files off and on
//! (best of 3 each, fresh destination per run). Caveat: if the temp dir
//! is tmpfs, absolute times flatter both paths; the comparison still
//! isolates per-file overhead, which is what the pool parallelizes.
//! On a real disk/USB/network target the gap is typically larger.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use mangcopy_engine::{run_job_blocking, JobSpec};

const FILES: usize = 2000;
const SIZE: usize = 64 * 1024;
const RUNS: usize = 3;

fn main() {
    let base = std::env::temp_dir().join(format!("mangcopy-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("tree");
    let contents = vec![0xA5u8; SIZE];
    for i in 0..FILES {
        let dir = src.join(format!("dir{:02}/sub{:02}", i % 20, (i / 20) % 10));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("file{i:04}.bin")), &contents).unwrap();
    }
    println!(
        "benchmark: {FILES} files x {} KiB nested, best of {RUNS}",
        SIZE / 1024
    );
    println!("temp dir: {}", base.display());

    let bench = |parallel: bool| -> f64 {
        let mut best = f64::INFINITY;
        for run in 0..RUNS {
            let dest: PathBuf = base.join(format!("out-{}-{run}", parallel as u8));
            let mut spec = JobSpec::new(vec![src.clone()], dest.clone());
            spec.parallel_small_files = parallel;
            let started = Instant::now();
            let report = run_job_blocking(spec).expect("bench job");
            let secs = started.elapsed().as_secs_f64();
            assert_eq!(report.succeeded(), FILES, "bench copy incomplete");
            assert_eq!(report.bytes_done, (FILES * SIZE) as u64);
            best = best.min(secs);
            let _ = fs::remove_dir_all(&dest);
        }
        best
    };

    // Warm-up (page cache / directory metadata) outside the timing.
    let _ = bench(false);

    let sequential = bench(false);
    let parallel = bench(true);
    let mib = (FILES * SIZE) as f64 / (1024.0 * 1024.0);
    println!(
        "sequential: {sequential:.3}s  ({:.0} files/s, {:.1} MiB/s)",
        FILES as f64 / sequential,
        mib / sequential
    );
    println!(
        "parallel:   {parallel:.3}s  ({:.0} files/s, {:.1} MiB/s)",
        FILES as f64 / parallel,
        mib / parallel
    );
    println!("speedup:    {:.2}x", sequential / parallel);

    let _ = fs::remove_dir_all(&base);
}
