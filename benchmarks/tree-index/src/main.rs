//! Sessions-tree index benchmark (SESSION_TREE_R1 slice 0.2).
//!
//! Builds a synthetic inventory of 10,000 sessions in 800 folders (20 sites × 4 roles × 10 racks, names like
//! `sw-7`, documentation addresses only), then times what the sidebar does:
//! - `folders`: `Store::folders` on a real store, and `build`: `Index::build` (both once per store change),
//! - `rows`: the visible-row list with nothing collapsed and no filter (once per collapse/expand),
//! - `longest`: the names that may not fit the sidebar, over all visible rows (once per change of the rows, #448),
//! - `arrange`: one Alt+Down on a folder, the store's part: 200 siblings get a place and the file is written (#448),
//! - `filter`: one keystroke of filtering ("sw-1", then "fw core"), the per-keystroke cost (R1 F3).
//!
//! Budgets (docs/performance/PERFORMANCE_BUDGET.md): session filter per keystroke p50 ≤ 3 ms, p99 ≤ 10 ms;
//! session tree load 10k ≤ 30 ms. Run: `cargo run --profile fast -p tree-index`.
//!
//! The index is compiled from the app's own source file, so this measures the code the sidebar runs.

#[path = "../../../apps/desktop/src/session_tree.rs"]
#[allow(dead_code)]
mod session_tree;

use myxterm_sessions::Entry;
use session_tree::{Index, ViewOpts, rows};
use std::collections::HashSet;
use std::time::{Duration, Instant};

const SITES: usize = 20;
const ROLES: [&str; 4] = ["Firewalls", "Switches", "Routers", "Servers"];
const RACKS: usize = 10;
const PER_RACK: usize = 13;
const RUNS: usize = 41;

fn inventory() -> (Vec<Entry>, Vec<Vec<String>>) {
    let mut entries = Vec::new();
    let mut n = 0usize;
    'outer: for site in 0..SITES {
        for role in ROLES {
            for rack in 0..RACKS {
                for i in 0..PER_RACK {
                    if n == 10_000 {
                        break 'outer;
                    }
                    let prefix = match role {
                        "Firewalls" => "fw",
                        "Switches" => "sw",
                        "Routers" => "rt",
                        _ => "srv",
                    };
                    // Documentation networks only (RFC 5737).
                    let host = format!(
                        "{}.{}",
                        ["192.0.2", "198.51.100", "203.0.113"][n % 3],
                        n % 250 + 1
                    );
                    let mut e = myxterm_sessions::entry(
                        &format!("{prefix}-{}", rack * PER_RACK + i + 1),
                        &host,
                        Some("ops"),
                        None,
                    );
                    e.id = format!("s-{n}");
                    e.folder = vec![
                        format!("Site-{:02}", site + 1),
                        role.to_string(),
                        format!("Rack {}", rack + 1),
                    ];
                    e.environment = Some(["prod", "staging", "lab"][n % 3].to_string());
                    e.favorite = n.is_multiple_of(500);
                    entries.push(e);
                    n += 1;
                }
            }
        }
    }
    // The store's folder set: every prefix, sorted (what `Store::folders` returns).
    let mut folders: Vec<Vec<String>> = Vec::new();
    for e in &entries {
        for k in 1..=e.folder.len() {
            folders.push(e.folder[..k].to_vec());
        }
    }
    folders.sort();
    folders.dedup();
    (entries, folders)
}

fn stats(mut v: Vec<Duration>) -> (f64, f64, f64) {
    v.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    let p = |q: f64| ms(v[((v.len() - 1) as f64 * q).round() as usize]);
    (p(0.5), p(0.99), ms(*v.last().expect("runs")))
}

fn main() {
    let (entries, folders) = inventory();
    let real_folders = folders.iter().filter(|f| f.len() == 3).count();
    println!(
        "inventory: {} sessions, {} folders ({} leaf folders), {} runs each, median / p99 / max",
        entries.len(),
        folders.len(),
        real_folders,
        RUNS
    );
    // `Store::folders` (the folder set the index is built from), on a real store in a temp directory.
    let dir = std::env::temp_dir().join(format!("myxterm-tree-index-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = myxterm_sessions::Store::load(dir.join("sessions.toml")).expect("store");
    store.import(entries.clone()).expect("import");
    let mut set = Vec::new();
    for _ in 0..RUNS {
        let t = Instant::now();
        assert_eq!(store.folders().len(), folders.len());
        set.push(t.elapsed());
    }
    // 200 folders side by side on the top level; the same two swap places again and again, each time one write.
    for i in 0..200 {
        let op = myxterm_sessions::Op::CreateFolder(vec![format!("Folder {i:03}")]);
        store.apply(op).expect("folder");
    }
    let mut names: Vec<String> = (0..200).map(|i| format!("Folder {i:03}")).collect();
    let mut arrange = Vec::new();
    for _ in 0..RUNS {
        names.swap(100, 101);
        let op = myxterm_sessions::Op::ArrangeFolders {
            parent: Vec::new(),
            names: names.clone(),
        };
        let t = Instant::now();
        assert!(store.apply(op).expect("arrange").is_some());
        arrange.push(t.elapsed());
    }
    let _ = std::fs::remove_dir_all(&dir);
    let mut build = Vec::new();
    let mut ix = Index::default();
    for _ in 0..RUNS {
        let t = Instant::now();
        ix = Index::build(&entries, &folders, &[]);
        build.push(t.elapsed());
    }
    let none = HashSet::new();
    let opts = |filter| ViewOpts {
        filter,
        collapsed: &none,
        local: true,
        ssh_config: true,
        sessions_first: false,
        new_folder_in: None,
        heading_of: None,
        folded: &[],
    };
    let mut all = Vec::new();
    let mut count = 0;
    for _ in 0..RUNS {
        let t = Instant::now();
        count = rows(&ix, &opts("")).len();
        all.push(t.elapsed());
    }
    let mut longest = Vec::new();
    for _ in 0..RUNS {
        let shown = rows(&ix, &opts(""));
        let t = Instant::now();
        let mut top = session_tree::Longest::new();
        for (i, r) in shown.iter().enumerate() {
            if let session_tree::Row::Session { entry, .. } = r {
                top.push(session_tree::name_px(&entries[*entry as usize].name), i);
            }
        }
        std::hint::black_box(&top);
        longest.push(t.elapsed());
    }
    let mut filter = Vec::new();
    let mut hits = (0, 0);
    for _ in 0..RUNS {
        let t = Instant::now();
        hits.0 = rows(&ix, &opts("sw-1")).len();
        filter.push(t.elapsed());
        let t = Instant::now();
        hits.1 = rows(&ix, &opts("fw site-07")).len();
        filter.push(t.elapsed());
    }
    let report = |name: &str, s: (f64, f64, f64), note: String| {
        println!(
            "{name:<8} {:>7.3} ms {:>7.3} ms {:>7.3} ms   {note}",
            s.0, s.1, s.2
        )
    };
    report(
        "folders",
        stats(set),
        "Store::folders(), before every build".into(),
    );
    report(
        "build",
        stats(build),
        "budget: tree load ≤ 30 ms (with folders)".into(),
    );
    report(
        "rows",
        stats(all),
        format!("{count} visible rows, nothing collapsed"),
    );
    report(
        "longest",
        stats(longest),
        "once per change of the rows".into(),
    );
    report(
        "arrange",
        stats(arrange),
        "one key press: 200 folders, one write of 10,000 sessions".into(),
    );
    report(
        "filter",
        stats(filter),
        format!(
            "{} and {} rows; budget p50 ≤ 3 ms, p99 ≤ 10 ms",
            hits.0, hits.1
        ),
    );
}
