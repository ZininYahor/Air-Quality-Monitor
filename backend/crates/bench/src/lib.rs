//! A small benchmark harness on `std::time::Instant` and `std::hint::black_box`,
//! and the inputs the CPU benchmarks share (`benches/cpu.rs`).
//!
//! What the numbers are: native nanoseconds of the pure Rust paths, built with
//! the release profile (`cargo bench` uses it). They are a proxy, not
//! Cloudflare CPU milliseconds: the Worker runs the same code as wasm32 in V8
//! (typically slower than native), and it also pays for what cannot run
//! natively (JS values for D1 binds, `serde_wasm_bindgen` row conversion,
//! `Response` building). Compare runs of this harness with each other, and
//! with the 10 ms CPU limit only as an order of magnitude.

use std::hint::black_box;
use std::time::{Duration, Instant};

pub mod fixtures;

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

/// One benchmark's result, in nanoseconds per call.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    /// Median over the samples.
    pub median_ns: f64,
    /// Fastest sample.
    pub min_ns: f64,
    /// Slowest sample.
    pub max_ns: f64,
    /// Median absolute deviation from the median, in percent of the median:
    /// the spread within this run.
    pub mad_pct: f64,
    /// Calls timed together in one sample.
    pub iters: u64,
    /// Number of samples.
    pub samples: usize,
}

/// Summarizes per-call times (one value per sample). `None` for no samples.
pub fn summarize(per_call_ns: &[f64], iters: u64) -> Option<Stats> {
    if per_call_ns.is_empty() {
        return None;
    }
    let mut sorted = per_call_ns.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = median_of_sorted(&sorted);
    let mut deviations: Vec<f64> = sorted.iter().map(|v| (v - median).abs()).collect();
    deviations.sort_by(f64::total_cmp);
    let mad = median_of_sorted(&deviations);
    Some(Stats {
        median_ns: median,
        min_ns: sorted[0],
        max_ns: sorted[sorted.len() - 1],
        mad_pct: if median > 0.0 {
            mad / median * 100.0
        } else {
            0.0
        },
        iters,
        samples: sorted.len(),
    })
}

fn median_of_sorted(sorted: &[f64]) -> f64 {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

/// `ns` as a short human-readable time: "850 ns", "12.3 µs", "4.56 ms".
pub fn format_ns(ns: f64) -> String {
    if ns < 1_000.0 {
        format!("{ns:.0} ns")
    } else if ns < 1_000_000.0 {
        format!("{:.1} µs", ns / 1_000.0)
    } else {
        format!("{:.2} ms", ns / 1_000_000.0)
    }
}

// ---------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------

/// The Workers Free CPU limit per invocation, for the "of 10 ms" column.
pub const CPU_LIMIT_NS: f64 = 10_000_000.0;

/// Options from the command line (`cargo bench -p aqm-bench -- <options>`):
/// `--filter <text>` runs only names containing it, `--json <path>` writes the
/// results, `--samples <n>` (default 25), `--quick` (fewer, shorter samples).
#[derive(Clone, Debug)]
pub struct Options {
    pub filter: Option<String>,
    pub json: Option<String>,
    pub samples: usize,
    pub sample_time: Duration,
    pub warmup: Duration,
}

impl Options {
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
        let mut options = Options {
            filter: None,
            json: None,
            samples: 25,
            sample_time: Duration::from_millis(4),
            warmup: Duration::from_millis(60),
        };
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                // `cargo bench` passes this to every bench binary.
                "--bench" => {}
                "--filter" => options.filter = Some(args.next().ok_or("--filter needs a value")?),
                "--json" => options.json = Some(args.next().ok_or("--json needs a path")?),
                "--samples" => {
                    let n = args.next().ok_or("--samples needs a number")?;
                    options.samples = n
                        .parse::<usize>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("--samples must be a positive number")?;
                }
                "--quick" => {
                    options.samples = 7;
                    options.sample_time = Duration::from_millis(1);
                    options.warmup = Duration::from_millis(10);
                }
                other if !other.starts_with('-') && options.filter.is_none() => {
                    options.filter = Some(other.to_owned());
                }
                other => return Err(format!("unknown option {other}")),
            }
        }
        Ok(options)
    }
}

/// Runs benchmarks one after another and collects their results.
pub struct Runner {
    options: Options,
    results: Vec<(String, String, Stats)>,
}

impl Runner {
    pub fn new(options: Options) -> Runner {
        Runner {
            options,
            results: Vec::new(),
        }
    }

    /// Times `f`. `note` says what one call covers (printed and saved).
    pub fn bench<T>(&mut self, name: &str, note: &str, mut f: impl FnMut() -> T) {
        if let Some(filter) = &self.options.filter {
            if !name.contains(filter.as_str()) {
                return;
            }
        }
        // Calibrate: double the calls per sample until one sample takes at
        // least a quarter of the target, then scale to the target.
        let mut iters: u64 = 1;
        let elapsed = loop {
            let elapsed = time(&mut f, iters);
            if elapsed >= self.options.sample_time / 4 || iters >= 1 << 30 {
                break elapsed;
            }
            iters *= 2;
        };
        let per_call = elapsed.as_secs_f64() / iters as f64;
        let target = self.options.sample_time.as_secs_f64();
        iters = ((target / per_call.max(1e-12)) as u64).clamp(1, 1 << 32);

        let warmup_end = Instant::now() + self.options.warmup;
        while Instant::now() < warmup_end {
            time(&mut f, iters);
        }
        let samples: Vec<f64> = (0..self.options.samples)
            .map(|_| time(&mut f, iters).as_nanos() as f64 / iters as f64)
            .collect();
        let stats = summarize(&samples, iters).expect("at least one sample");
        println!(
            "{name:<44} {:>10}  min {:>10}  ±{:>4.1}%  {:>7.3}% of 10 ms",
            format_ns(stats.median_ns),
            format_ns(stats.min_ns),
            stats.mad_pct,
            stats.median_ns / CPU_LIMIT_NS * 100.0
        );
        self.results.push((name.to_owned(), note.to_owned(), stats));
    }

    /// Prints the footer and writes the JSON file if asked for.
    pub fn finish(self) -> std::io::Result<()> {
        println!(
            "\n{} benchmarks; median per call, native release build (a proxy, not Cloudflare CPU time)",
            self.results.len()
        );
        if let Some(path) = &self.options.json {
            let results: Vec<serde_json::Value> = self
                .results
                .iter()
                .map(|(name, note, s)| {
                    serde_json::json!({
                        "name": name,
                        "note": note,
                        "median_ns": s.median_ns,
                        "min_ns": s.min_ns,
                        "max_ns": s.max_ns,
                        "mad_pct": s.mad_pct,
                        "iters": s.iters,
                        "samples": s.samples,
                    })
                })
                .collect();
            let doc = serde_json::json!({
                "harness": "aqm-bench cpu (native, release profile)",
                "arch": std::env::consts::ARCH,
                "os": std::env::consts::OS,
                "unix_time": std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                "results": results,
            });
            let text = serde_json::to_string_pretty(&doc).map_err(std::io::Error::other)?;
            std::fs::write(path, text + "\n")?;
            println!("results written to {path}");
        }
        Ok(())
    }
}

fn time<T>(f: &mut impl FnMut() -> T, iters: u64) -> Duration {
    let start = Instant::now();
    for _ in 0..iters {
        black_box(f());
    }
    start.elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_odd_and_even() {
        let s = summarize(&[5.0, 1.0, 3.0], 10).unwrap();
        assert_eq!((s.median_ns, s.min_ns, s.max_ns), (3.0, 1.0, 5.0));
        // deviations 2, 2, 0 -> MAD 2 -> 66.7 % of 3
        assert!((s.mad_pct - 200.0 / 3.0).abs() < 1e-9);
        assert_eq!((s.iters, s.samples), (10, 3));

        let s = summarize(&[4.0, 1.0, 3.0, 2.0], 1).unwrap();
        assert_eq!(s.median_ns, 2.5);
        assert!(summarize(&[], 1).is_none());
    }

    #[test]
    fn summarize_zero_median_has_zero_spread() {
        let s = summarize(&[0.0, 0.0, 0.0], 1).unwrap();
        assert_eq!(s.mad_pct, 0.0);
    }

    #[test]
    fn format_ns_units() {
        assert_eq!(format_ns(850.0), "850 ns");
        assert_eq!(format_ns(12_345.0), "12.3 µs");
        assert_eq!(format_ns(4_560_000.0), "4.56 ms");
    }

    #[test]
    fn options_parse() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o =
            Options::from_args(args(&["--bench", "--filter", "otlp", "--json", "x.json"])).unwrap();
        assert_eq!(o.filter.as_deref(), Some("otlp"));
        assert_eq!(o.json.as_deref(), Some("x.json"));
        assert_eq!(o.samples, 25);
        let o = Options::from_args(args(&["--quick", "cron"])).unwrap();
        assert_eq!((o.samples, o.filter.as_deref()), (7, Some("cron")));
        assert!(Options::from_args(args(&["--samples", "0"])).is_err());
        assert!(Options::from_args(args(&["--nope"])).is_err());
    }
}
