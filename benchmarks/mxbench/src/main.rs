//! `mxbench`: MyXterm benchmark harness (T2.1). See benchmarks/README.md for methodology.

// Unsafe only in `alloc` (the counting allocator of `mxbench frame`), which allows it explicitly.
#![deny(unsafe_code)]

mod alloc;
mod corpus;
mod frame;
mod result;
mod sample;
mod stats;
mod throughput;

use result::BenchResult;
use stats::{Verdict, compare};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

#[global_allocator]
static GLOBAL: alloc::Counting = alloc::Counting;

const USAGE: &str = "\
mxbench — MyXterm benchmark harness

USAGE
  mxbench corpus     --kind <K> --size <SIZE> [--seed N] [--out FILE]
  mxbench throughput --kind <K> --size <SIZE> --subject <NAME> [--runs N] [--warmup N] [--seed N]
                     [--commit SHA] [--notes TEXT] [--json FILE]
  mxbench sample     --pid <PID> --subject <NAME> [--seconds S] [--interval-ms MS] [--tree]
                     [--commit SHA] [--notes TEXT] [--json FILE]
  mxbench frame      --subject <NAME> [--mode rebuild|damage|rebuild,damage] [--cols 120] [--rows 40] [--frames N] [--warmup N]
                     [--runs N] [--commit SHA] [--notes TEXT] [--json FILE]
  mxbench compare    <BASE.json> <HEAD.json> [--threshold PCT]
  mxbench show       <RESULT.json>

  K     ascii | sgr | unicode | scroll | longlines
  SIZE  bytes with optional K/M/G suffix (binary), e.g. 64M
  frame runs in process (no window): time and allocations of the terminal side of one frame. Several modes are
        measured interleaved; with --json FILE each mode is written to FILE with `-<mode>` before the extension.
  throughput must run INSIDE the terminal under test. compare exits 1 on any regression beyond the threshold (default 5 %).
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("mxbench: {e}");
            ExitCode::from(2)
        }
    }
}

fn dispatch(args: &[String]) -> Result<ExitCode, String> {
    let Some((cmd, rest)) = args.split_first() else {
        print!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    };
    let flags = Flags::parse(rest)?;
    match cmd.as_str() {
        "corpus" => {
            let kind = flags.kind()?;
            let size = flags.size()?;
            let seed = flags.u64_or("seed", 1)?;
            let written = match flags.get("out") {
                Some(path) => {
                    let f = fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
                    let mut w = BufWriter::with_capacity(1 << 20, f);
                    let n =
                        corpus::generate(kind, size, seed, &mut w).map_err(|e| e.to_string())?;
                    w.flush().map_err(|e| e.to_string())?;
                    n
                }
                None => {
                    let mut w = BufWriter::with_capacity(1 << 20, io::stdout().lock());
                    let n =
                        corpus::generate(kind, size, seed, &mut w).map_err(|e| e.to_string())?;
                    w.flush().map_err(|e| e.to_string())?;
                    n
                }
            };
            eprintln!("mxbench: wrote {written} bytes of `{}`", kind.name());
            Ok(ExitCode::SUCCESS)
        }
        "throughput" => {
            let opts = throughput::Options {
                kind: flags.kind()?,
                size: flags.size()?,
                seed: flags.u64_or("seed", 1)?,
                runs: flags.u64_or("runs", 10)? as usize,
                warmup: flags.u64_or("warmup", 2)? as usize,
                subject: flags.required("subject")?.to_string(),
                commit: flags.get("commit").map(str::to_string),
                notes: flags.get("notes").map(str::to_string),
            };
            let result = throughput::run(&opts)?;
            finish(&result, flags.get("json"))
        }
        "frame" => {
            let mode = flags.get("mode").unwrap_or("rebuild");
            let opts = frame::Options {
                modes: frame::Mode::parse_list(mode)
                    .ok_or_else(|| format!("unknown mode `{mode}`"))?,
                cols: u16::try_from(flags.u64_or("cols", 120)?).map_err(|_| "--cols too large")?,
                rows: u16::try_from(flags.u64_or("rows", 40)?).map_err(|_| "--rows too large")?,
                frames: flags.u64_or("frames", 300)? as usize,
                warmup: flags.u64_or("warmup", 30)? as usize,
                runs: flags.u64_or("runs", 5)?.max(1) as usize,
                subject: flags.required("subject")?.to_string(),
                commit: flags.get("commit").map(str::to_string),
                notes: flags.get("notes").map(str::to_string),
            };
            let results = frame::run(&opts)?;
            let several = results.len() > 1;
            for result in &results {
                let json = flags.get("json").map(|path| {
                    if several {
                        let mode = result.benchmark.trim_start_matches("frame/");
                        match path.rsplit_once('.') {
                            Some((stem, ext)) => format!("{stem}-{mode}.{ext}"),
                            None => format!("{path}-{mode}"),
                        }
                    } else {
                        path.to_string()
                    }
                });
                let _ = finish(result, json.as_deref())?;
            }
            Ok(ExitCode::SUCCESS)
        }
        "sample" => {
            let opts = sample::Options {
                pid: flags.u64_required("pid")? as u32,
                seconds: flags.u64_or("seconds", 60)?,
                interval_ms: flags.u64_or("interval-ms", 1000)?,
                tree: flags.has("tree"),
                subject: flags.required("subject")?.to_string(),
                commit: flags.get("commit").map(str::to_string),
                notes: flags.get("notes").map(str::to_string),
            };
            let result = sample::run(&opts)?;
            finish(&result, flags.get("json"))
        }
        "compare" => {
            let [base, head] = flags.positional.as_slice() else {
                return Err("compare needs <BASE.json> <HEAD.json>".into());
            };
            let threshold = flags.f64_or("threshold", 5.0)?;
            let (base, head) = (load(base)?, load(head)?);
            if base.benchmark != head.benchmark {
                return Err(format!(
                    "different benchmarks: `{}` vs `{}`",
                    base.benchmark, head.benchmark
                ));
            }
            let mut regressed = false;
            println!(
                "{} : {} → {}  (noise ±{threshold} %)",
                base.benchmark, base.meta.subject, head.meta.subject
            );
            for (name, b) in &base.metrics {
                let Some(h) = head.metrics.get(name) else {
                    continue;
                };
                let verdict = compare(b.summary.median, h.summary.median, b.direction, threshold);
                let label = match verdict {
                    Verdict::Same => "same".to_string(),
                    Verdict::Improved(p) => format!("better by {p:.1} %"),
                    Verdict::Regressed(p) => {
                        regressed = true;
                        format!("WORSE by {p:.1} %")
                    }
                };
                println!(
                    "  {name:<12} median {:>10.3} → {:>10.3} {:<14} {label}",
                    b.summary.median, h.summary.median, b.unit
                );
            }
            Ok(if regressed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        }
        "show" => {
            let [path] = flags.positional.as_slice() else {
                return Err("show needs <RESULT.json>".into());
            };
            print_summary(&load(path)?);
            Ok(ExitCode::SUCCESS)
        }
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    }
}

fn finish(result: &BenchResult, json: Option<&str>) -> Result<ExitCode, String> {
    let default = format!(
        "mxbench-{}-{}.json",
        result.benchmark.replace('/', "-"),
        result.meta.unix_time
    );
    let path = json.unwrap_or(&default);
    let text = serde_json::to_string_pretty(result).map_err(|e| e.to_string())?;
    fs::write(path, text + "\n").map_err(|e| format!("{path}: {e}"))?;
    print_summary(result);
    println!("saved {path}");
    Ok(ExitCode::SUCCESS)
}

fn print_summary(r: &BenchResult) {
    println!(
        "{} — {} ({} {} {}, {})",
        r.benchmark, r.meta.subject, r.meta.os, r.meta.os_version, r.meta.arch, r.meta.cpu
    );
    for (name, m) in &r.metrics {
        let s = &m.summary;
        println!(
            "  {name:<12} n={:<3} median {:>10.3}  p95 {:>10.3}  p99 {:>10.3}  min {:>10.3}  max {:>10.3}  {}",
            s.n, s.median, s.p95, s.p99, s.min, s.max, m.unit
        );
    }
}

fn load(path: &str) -> Result<BenchResult, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let r: BenchResult = serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
    if r.schema != result::SCHEMA {
        return Err(format!("{path}: unsupported schema {}", r.schema));
    }
    Ok(r)
}

/// Minimal flag parser: `--name value`, `--switch`, and positional arguments.
struct Flags {
    named: HashMap<String, Option<String>>,
    positional: Vec<String>,
}

const SWITCHES: &[&str] = &["tree"];

impl Flags {
    fn parse(args: &[String]) -> Result<Flags, String> {
        let mut named = HashMap::new();
        let mut positional = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                if SWITCHES.contains(&name) {
                    named.insert(name.to_string(), None);
                } else {
                    let v = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
                    named.insert(name.to_string(), Some(v.clone()));
                }
            } else {
                positional.push(a.clone());
            }
        }
        Ok(Flags { named, positional })
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.named.get(k).and_then(|v| v.as_deref())
    }
    fn has(&self, k: &str) -> bool {
        self.named.contains_key(k)
    }
    fn required(&self, k: &str) -> Result<&str, String> {
        self.get(k).ok_or_else(|| format!("--{k} is required"))
    }
    fn u64_or(&self, k: &str, default: u64) -> Result<u64, String> {
        self.get(k).map_or(Ok(default), |v| {
            v.parse().map_err(|_| format!("--{k}: not a number: {v}"))
        })
    }
    fn u64_required(&self, k: &str) -> Result<u64, String> {
        self.required(k)?
            .parse()
            .map_err(|_| format!("--{k}: not a number"))
    }
    fn f64_or(&self, k: &str, default: f64) -> Result<f64, String> {
        self.get(k).map_or(Ok(default), |v| {
            v.parse().map_err(|_| format!("--{k}: not a number: {v}"))
        })
    }
    fn kind(&self) -> Result<corpus::Kind, String> {
        let k = self.required("kind")?;
        corpus::Kind::parse(k).ok_or_else(|| format!("unknown kind `{k}`"))
    }
    fn size(&self) -> Result<u64, String> {
        parse_size(self.required("size")?)
    }
}

fn parse_size(s: &str) -> Result<u64, String> {
    let (num, mult) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 1u64 << 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 1u64 << 30),
        _ => (s, 1),
    };
    let n: u64 = num.parse().map_err(|_| format!("bad size `{s}`"))?;
    n.checked_mul(mult)
        .ok_or_else(|| format!("size `{s}` overflows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(parse_size("512"), Ok(512));
        assert_eq!(parse_size("4K"), Ok(4096));
        assert_eq!(parse_size("64M"), Ok(64 << 20));
        assert_eq!(parse_size("1g"), Ok(1 << 30));
        assert!(parse_size("x").is_err());
        assert!(parse_size("99999999999999999999G").is_err());
    }

    #[test]
    fn flags_parse_named_switch_and_positional() {
        let args: Vec<String> = ["a.json", "--threshold", "3", "--tree", "b.json"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let f = Flags::parse(&args).expect("parses");
        assert_eq!(f.positional, vec!["a.json", "b.json"]);
        assert_eq!(f.f64_or("threshold", 5.0), Ok(3.0));
        assert!(f.has("tree"));
        assert!(Flags::parse(&["--runs".to_string()]).is_err());
    }
}
