//! Results: grouping (B7), the summary that accounts for every selected host, untrusted-output display, and export.

use crate::outcome::{HostResult, HostState, Knowledge, Output};
use crate::plan::{ExcludedRow, RunPlan};
use serde::Serialize;
use std::collections::HashMap;

/// What a group's members have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    /// Same state, exit status and byte-identical, complete, non-empty stdout and stderr.
    SameOutput,
    /// Same state and exit status, and no output at all (never called "same output", B7).
    NoOutput,
    /// One host whose output was truncated: never compared with anything.
    Truncated,
    /// Nothing ran (excluded, skipped, failed before sending, queued): grouped by state and reason.
    NotRun,
    /// Sent, outcome unknown, or still running: grouped by state.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub kind: GroupKind,
    /// Leads the header: the state word and exit status ("failed, exit 1").
    pub headline: String,
    /// Target ids, in plan order.
    pub members: Vec<usize>,
    /// The canary is a member of this group (marked, never the reference by fiat).
    pub has_canary: bool,
}

impl Group {
    /// "34 hosts · ok, exit 0 · same output", "6 hosts · failed, exit 1 · no output".
    pub fn header(&self) -> String {
        let n = self.members.len();
        let hosts = if n == 1 {
            "1 host".to_string()
        } else {
            format!("{n} hosts")
        };
        let tail = match self.kind {
            GroupKind::SameOutput if n > 1 => " \u{b7} same output",
            GroupKind::SameOutput => "",
            GroupKind::NoOutput => " \u{b7} no output",
            GroupKind::Truncated => " \u{b7} output truncated, not compared",
            GroupKind::NotRun | GroupKind::Unknown => "",
        };
        format!("{} \u{b7} {hosts}{tail}", self.headline)
    }
}

fn headline(s: &HostState) -> String {
    match (s, s.exit(), s.detail()) {
        (HostState::Finished { .. }, Some(code), _) => format!("{}, exit {code}", s.word()),
        (
            HostState::Finished {
                signal: Some(sig), ..
            },
            None,
            _,
        ) => format!("{}, signal {sig}", s.word()),
        (HostState::NotStarted { .. } | HostState::Skipped { .. }, _, Some(d)) => d,
        (HostState::Excluded { .. }, _, Some(d)) => {
            format!("{}: {d}", s.word())
        }
        _ => s.word().to_string(),
    }
}

/// Groups targets by the exact tuple (state, exit, stdout bytes, stderr bytes) across every host (B7). Largest group
/// first, then by the first member's id; members in plan order.
pub fn group(results: &[HostResult], canaries: &[usize]) -> Vec<Group> {
    #[derive(PartialEq, Eq, Hash)]
    enum Key<'a> {
        Output(&'a HostState, &'a [u8], &'a [u8], &'a [u8], &'a [u8]),
        Empty(&'a HostState),
        Single(usize),
        State(String),
    }
    let mut order: Vec<(GroupKind, String, Vec<usize>)> = Vec::new();
    let mut index: HashMap<Key, usize> = HashMap::new();
    for (id, r) in results.iter().enumerate() {
        let (key, kind) = match r.state.knowledge() {
            Knowledge::NeverStarted => (Key::State(headline(&r.state)), GroupKind::NotRun),
            Knowledge::InProgress | Knowledge::SentOutcomeUnknown => {
                (Key::State(headline(&r.state)), GroupKind::Unknown)
            }
            Knowledge::Finished if r.stdout.truncated() || r.stderr.truncated() => {
                (Key::Single(id), GroupKind::Truncated)
            }
            Knowledge::Finished if r.stdout.is_empty() && r.stderr.is_empty() => {
                (Key::Empty(&r.state), GroupKind::NoOutput)
            }
            Knowledge::Finished => (
                Key::Output(
                    &r.state,
                    &r.stdout.head,
                    &r.stdout.tail,
                    &r.stderr.head,
                    &r.stderr.tail,
                ),
                GroupKind::SameOutput,
            ),
        };
        let at = match index.get(&key) {
            Some(i) => *i,
            None => {
                let i = order.len();
                order.push((kind, headline(&r.state), Vec::new()));
                index.insert(key, i);
                i
            }
        };
        order[at].2.push(id);
    }
    let mut groups: Vec<Group> = order
        .into_iter()
        .map(|(kind, headline, members)| Group {
            kind,
            headline,
            has_canary: canaries.iter().any(|c| members.contains(c)),
            members,
        })
        .collect();
    groups.sort_by(|a, b| {
        b.members
            .len()
            .cmp(&a.members.len())
            .then(a.members[0].cmp(&b.members[0]))
    });
    groups
}

/// The line that accounts for every selected host (B7): "Ran on 31 of 40: 28 ok, 2 failed, 1 outcome unknown;
/// 9 not run (3 excluded, 2 host key not trusted, 4 not started)". Plan exclusions count as selected.
pub fn summary(plan: &RunPlan, results: &[HostResult]) -> String {
    let selected = plan.selected_count();
    let mut ok = 0;
    let mut failed = 0;
    let mut unknown = 0;
    let mut running = 0;
    let mut not_run: Vec<(String, usize)> = Vec::new();
    let mut bump = |word: String| match not_run.iter_mut().find(|(w, _)| *w == word) {
        Some((_, n)) => *n += 1,
        None => not_run.push((word, 1)),
    };
    for r in results {
        match r.state.knowledge() {
            Knowledge::Finished if r.state.is_ok() => ok += 1,
            Knowledge::Finished => failed += 1,
            Knowledge::SentOutcomeUnknown => unknown += 1,
            Knowledge::InProgress => running += 1,
            Knowledge::NeverStarted => bump(match &r.state {
                HostState::Queued | HostState::Connecting => "queued".into(),
                HostState::Excluded { .. } => "excluded".into(),
                HostState::Skipped { .. } => "not started".into(),
                other => other.word().into(),
            }),
        }
    }
    let excluded_rows = plan.excluded.len();
    if excluded_rows > 0 {
        match not_run.iter_mut().find(|(w, _)| w == "excluded") {
            Some((_, n)) => *n += excluded_rows,
            None => not_run.push(("excluded".into(), excluded_rows)),
        }
    }
    let ran = ok + failed + unknown + running;
    let mut s = format!("Ran on {ran} of {selected}: {ok} ok, {failed} failed");
    if unknown > 0 {
        s.push_str(&format!(", {unknown} outcome unknown"));
    }
    if running > 0 {
        s.push_str(&format!(", {running} running"));
    }
    let nr: usize = not_run.iter().map(|(_, n)| n).sum();
    if nr > 0 {
        let parts: Vec<String> = not_run.iter().map(|(w, n)| format!("{n} {w}")).collect();
        s.push_str(&format!("; {nr} not run ({})", parts.join(", ")));
    }
    s
}

/// Remote output is untrusted (B7): escape sequences and other controls are shown as visible characters, never
/// interpreted. Newline and tab stay; CR, ESC, other C0/C1 controls, DEL, bidi and zero-width characters become
/// Unicode control pictures or `⟨U+XXXX⟩`.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' | '\t' => out.push(ch),
            c @ '\0'..='\u{1f}' => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('?')),
            '\u{7f}' => out.push('\u{2421}'),
            c if c.is_control() || crate::command::is_hidden(c) => {
                out.push_str(&format!("\u{27E8}U+{:04X}\u{27E9}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// The first non-empty line for the table: stderr first for a host that did not succeed (B7), else stdout.
pub fn first_line(r: &HostResult) -> String {
    let pick = |o: &Output| {
        o.first_line().map(|l| {
            let v = visible(&l);
            if v.chars().count() > 200 {
                v.chars().take(200).collect::<String>() + "\u{2026}"
            } else {
                v
            }
        })
    };
    let (a, b) = if r.state.is_ok() {
        (&r.stdout, &r.stderr)
    } else {
        (&r.stderr, &r.stdout)
    };
    pick(a).or_else(|| pick(b)).unwrap_or_default()
}

/// A TSV cell: tabs, newlines, CR and backslashes escaped; a cell a spreadsheet would read as a formula (`=`, `+`,
/// `-`, `@`, or a leading tab/CR) gets a leading `'` (B7).
pub fn tsv_cell(s: &str) -> String {
    // Remote output may carry escape sequences: a `cat` of the file must not interpret them (S5).
    let s = &visible(s);
    let mut out = String::with_capacity(s.len() + 1);
    if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        out.push('\'');
    }
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

#[derive(Serialize)]
struct ExportRow<'a> {
    name: &'a str,
    address: String,
    route: String,
    environment: String,
    state: &'static str,
    detail: Option<String>,
    exit: Option<u32>,
    duration_ms: Option<u128>,
    connected_ip: Option<&'a str>,
    host_key: Option<&'a str>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

fn rows<'a>(plan: &'a RunPlan, results: &'a [HostResult]) -> Vec<ExportRow<'a>> {
    let mut v: Vec<ExportRow> = plan
        .targets
        .iter()
        .zip(results)
        .map(|(t, r)| ExportRow {
            name: &t.name,
            address: t.endpoint.display(),
            route: t.route(),
            environment: t.env.plate(),
            state: r.state.word(),
            detail: r.state.detail(),
            exit: r.state.exit(),
            duration_ms: r.duration.map(|d| d.as_millis()),
            connected_ip: r.connected_ip.as_deref(),
            host_key: r.host_key.as_deref(),
            stdout: r.stdout.text(),
            stderr: r.stderr.text(),
            stdout_truncated: r.stdout.truncated(),
            stderr_truncated: r.stderr.truncated(),
        })
        .collect();
    v.extend(plan.excluded.iter().map(|e: &ExcludedRow| ExportRow {
        name: &e.name,
        address: e.endpoint.as_ref().map(|p| p.display()).unwrap_or_default(),
        route: String::new(),
        environment: e.env.plate(),
        state: "excluded",
        detail: Some(e.reason.reason()),
        exit: None,
        duration_ms: None,
        connected_ip: None,
        host_key: None,
        stdout: String::new(),
        stderr: String::new(),
        stdout_truncated: false,
        stderr_truncated: false,
    }));
    v
}

/// Tab-separated export with a header row; every selected host is a row (excluded ones too).
pub fn to_tsv(plan: &RunPlan, results: &[HostResult]) -> String {
    let mut s = String::from(
        "name\taddress\troute\tenvironment\tstate\tdetail\texit\tduration_ms\tconnected_ip\thost_key\tstdout\tstderr\n",
    );
    for r in rows(plan, results) {
        let cells = [
            r.name.to_string(),
            r.address,
            r.route,
            r.environment,
            r.state.to_string(),
            r.detail.unwrap_or_default(),
            r.exit.map(|e| e.to_string()).unwrap_or_default(),
            r.duration_ms.map(|d| d.to_string()).unwrap_or_default(),
            r.connected_ip.unwrap_or_default().to_string(),
            r.host_key.unwrap_or_default().to_string(),
            r.stdout,
            r.stderr,
        ];
        let line: Vec<String> = cells.iter().map(|c| tsv_cell(c)).collect();
        s.push_str(&line.join("\t"));
        s.push('\n');
    }
    s
}

/// JSON export: `{run_id, command, summary, hosts: [...]}`.
pub fn to_json(plan: &RunPlan, results: &[HostResult]) -> String {
    #[derive(Serialize)]
    struct Doc<'a> {
        run_id: &'a str,
        command: &'a str,
        summary: String,
        hosts: Vec<ExportRow<'a>>,
    }
    let doc = Doc {
        run_id: &plan.run_id,
        command: &plan.command,
        summary: summary(plan, results),
        hosts: rows(plan, results),
    };
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome::{Capture, Failure};
    use crate::plan::{AuthPlan, Candidate, Endpoint, Env, Exclusion, Resolved};

    fn out(b: &[u8]) -> Output {
        let mut c = Capture::new(64);
        c.push(b);
        c.finish()
    }

    fn fin(exit: u32, stdout: &[u8], stderr: &[u8]) -> HostResult {
        let mut r = HostResult::new(HostState::Finished {
            exit: Some(exit),
            signal: None,
        });
        r.stdout = out(stdout);
        r.stderr = out(stderr);
        r
    }

    #[test]
    fn groups_never_merge_different_exit_codes_or_states() {
        let results = vec![
            fin(0, b"", b""),
            fin(1, b"", b""),
            fin(0, b"", b""),
            fin(0, b"v1\n", b""),
            fin(0, b"v1\n", b""),
            fin(0, b"v2\n", b""),
            HostResult::new(HostState::OutcomeUnknown { why: "lost".into() }),
            HostResult::new(HostState::NotStarted {
                failure: Failure::HostKey("unknown".into()),
            }),
        ];
        let g = group(&results, &[3]);
        let by_members: Vec<_> = g.iter().map(|g| (g.kind, g.members.clone())).collect();
        assert_eq!(
            by_members,
            vec![
                (GroupKind::NoOutput, vec![0, 2]),
                (GroupKind::SameOutput, vec![3, 4]),
                (GroupKind::NoOutput, vec![1]),
                (GroupKind::SameOutput, vec![5]),
                (GroupKind::Unknown, vec![6]),
                (GroupKind::NotRun, vec![7]),
            ]
        );
        assert!(g[1].has_canary && !g[0].has_canary);
        // Headers lead with state and exit; empty output is "no output", never "same output".
        assert_eq!(g[0].header(), "ok, exit 0 \u{b7} 2 hosts \u{b7} no output");
        assert_eq!(
            g[2].header(),
            "failed, exit 1 \u{b7} 1 host \u{b7} no output"
        );
        assert_eq!(
            g[1].header(),
            "ok, exit 0 \u{b7} 2 hosts \u{b7} same output"
        );
    }

    #[test]
    fn truncated_output_is_never_the_same() {
        let big = vec![b'x'; 200];
        let results = vec![fin(0, &big, b""), fin(0, &big, b"")];
        let g = group(&results, &[]);
        assert_eq!(g.len(), 2);
        assert!(
            g.iter()
                .all(|g| g.kind == GroupKind::Truncated && g.members.len() == 1)
        );
        // stderr differs only: different groups.
        let g = group(&[fin(0, b"a", b"e1"), fin(0, b"a", b"e2")], &[]);
        assert_eq!(g.len(), 2);
    }

    #[test]
    fn escapes_are_shown_never_interpreted() {
        assert_eq!(
            visible("a\u{2028}b\u{E0041}"),
            "a\u{27E8}U+2028\u{27E9}b\u{27E8}U+E0041\u{27E9}"
        );
        assert_eq!(
            visible("a\x1b[31mred\r\x07\u{7f}\u{202E}z\tq\n"),
            "a\u{241B}[31mred\u{240D}\u{2407}\u{2421}\u{27E8}U+202E\u{27E9}z\tq\n"
        );
        let mut r = fin(1, b"fine\n", b"\n  \nboom\x1b[0m\n");
        assert_eq!(
            first_line(&r),
            "boom\u{241B}[0m",
            "stderr first for a failed host"
        );
        r.state = HostState::Finished {
            exit: Some(0),
            signal: None,
        };
        assert_eq!(first_line(&r), "fine");
    }

    #[test]
    fn tsv_neutralises_formulas_and_escapes_separators() {
        assert_eq!(tsv_cell("=HYPERLINK(\"x\")"), "'=HYPERLINK(\"x\")");
        assert_eq!(tsv_cell("+1"), "'+1");
        assert_eq!(tsv_cell("-2"), "'-2");
        assert_eq!(tsv_cell("@SUM"), "'@SUM");
        assert_eq!(
            tsv_cell("a\tb\nc\\d\r\x1b[2J"),
            "a\\tb\\nc\\\\d\u{240D}\u{241B}[2J"
        );
        assert_eq!(tsv_cell("plain"), "plain");
    }

    fn sample() -> (RunPlan, Vec<HostResult>) {
        let c = |id: &str| Candidate {
            session_id: id.into(),
            name: id.into(),
            folder: vec![],
            env: Env::from_tag(Some("lab")),
            resolved: Ok(Resolved {
                endpoint: Endpoint::new(format!("{id}.example"), 22, "u"),
                jumps: vec![],
                auth: AuthPlan::Agent,
                certificates: vec![],
            }),
        };
        let mut cands = vec![c("a"), c("b"), c("c"), c("d")];
        cands.push(Candidate {
            resolved: Err(Exclusion::SystemEngine),
            ..c("e")
        });
        let plan = RunPlan::build("r", "uptime", cands);
        let results = vec![
            fin(0, b"=cmd|' /C calc'!A0\n", b""),
            fin(2, b"", b"nope\n"),
            HostResult::new(HostState::Cancelled { sent: true }),
            HostResult::new(HostState::Skipped {
                why: "stopped".into(),
            }),
        ];
        (plan, results)
    }

    #[test]
    fn summary_accounts_for_every_selected_host() {
        let (plan, results) = sample();
        assert_eq!(
            summary(&plan, &results),
            "Ran on 3 of 5: 1 ok, 1 failed, 1 outcome unknown; 2 not run (1 not started, 1 excluded)"
        );
    }

    #[test]
    fn exports_include_every_row_and_stay_inert() {
        let (plan, results) = sample();
        let tsv = to_tsv(&plan, &results);
        assert_eq!(tsv.lines().count(), 1 + 5);
        assert!(tsv.contains("\t'=cmd|' /C calc'!A0\\n\t"), "{tsv}");
        let json: serde_json::Value = serde_json::from_str(&to_json(&plan, &results)).unwrap();
        assert_eq!(json["hosts"].as_array().unwrap().len(), 5);
        assert_eq!(json["hosts"][4]["state"], "excluded");
        assert_eq!(json["hosts"][2]["state"], "cancelled, outcome unknown");
    }
}
