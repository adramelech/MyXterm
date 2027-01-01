//! Keyword highlighting (TERM-015, UI_SPEC §2c): MobaXterm-style colouring of terminal output.
//!
//! Highlighting is a **decoration only**: it never changes grid content, copied text or log files. The renderer asks
//! [`Highlighter::spans`] for the spans of one visible line and draws them as foreground colours over the cells. A
//! span is a byte range of that line's text and a [`Role`]; the app maps roles to theme colours, so no rule ever
//! picks a raw colour (and none can use an environment colour).
//!
//! Rules come from built-in sets ([`RuleSet::generic`], [`RuleSet::network`], [`RuleSet::configuration`],
//! [`RuleSet::syslog`]) and from a rules text file ([`RuleSet::parse`]): one rule per line, `role  regex`, `#` comments. A bad line is reported with its
//! line number and skipped; it never fails the whole file (REG-025).
//!
//! Matching is bounded: at most [`MAX_RULES`] rules, patterns up to [`MAX_PATTERN`] bytes, a compiled-size limit per
//! regex, and lines longer than [`MAX_LINE`] are matched on their first `MAX_LINE` bytes only. The caller passes a
//! reused `Vec`, so a steady-state frame allocates nothing here.

use regex::{Regex, RegexBuilder};
use std::fmt;

/// What a match means. Earlier variants win when two matches overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Failures, denials, "down": red.
    Error,
    /// Warnings, degraded, retries: amber.
    Warning,
    /// Success, "up", established: green.
    Success,
    /// IPv4/IPv6 addresses, prefixes, MAC addresses.
    Address,
    /// Interface names (Gi0/1, eth0, ae1.100 …).
    Interface,
    /// URLs, and the keywords of a device's configuration.
    Url,
    /// Quiet context: timestamps, numbers with units.
    Muted,
}

impl Role {
    /// Every role, in table order (`role as usize` indexes [`RoleColours`]).
    pub const ALL: [Role; 7] = [
        Role::Error,
        Role::Warning,
        Role::Success,
        Role::Address,
        Role::Interface,
        Role::Url,
        Role::Muted,
    ];

    /// Roles that are drawn only in the [`Profile::Rich`] profile: they match nearly every line of network output, so
    /// a hue on every line would carry no information and hide errors (ENV_COLOUR_R1 §4.2).
    pub fn rich_only(self) -> bool {
        matches!(self, Role::Address | Role::Interface | Role::Url)
    }

    /// The word [`Role::parse`] reads back.
    pub fn name(self) -> &'static str {
        match self {
            Role::Error => "error",
            Role::Warning => "warning",
            Role::Success => "success",
            Role::Address => "address",
            Role::Interface => "interface",
            Role::Url => "url",
            Role::Muted => "muted",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        Some(match s.to_ascii_lowercase().as_str() {
            "error" | "err" | "red" => Role::Error,
            "warning" | "warn" | "amber" | "yellow" => Role::Warning,
            "success" | "ok" | "green" => Role::Success,
            "address" | "ip" => Role::Address,
            "interface" | "if" => Role::Interface,
            "url" | "link" => Role::Url,
            "muted" | "dim" => Role::Muted,
            _ => return None,
        })
    }
}

/// A highlighted byte range of one line.
/// How much output colouring draws (ENV_COLOUR_R1 §4.2). One app-wide setting; the default is [`Profile::Standard`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Profile {
    Off,
    /// Errors, warnings, state changes to up/established, quiet timestamps.
    #[default]
    Standard,
    /// Standard plus addresses, interface names, URLs and the generic success words (the MobaXterm look).
    Rich,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub role: Role,
}

/// Which profile draws a built-in rule.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tier {
    Standard,
    Rich,
}
use Tier::{Rich as R, Standard as S};

pub const MAX_RULES: usize = 256;
/// Rules a user makes: each costs a search per visible line and frame.
pub const MAX_OWN: usize = 50;
pub const MAX_PATTERN: usize = 512;
pub const MAX_LINE: usize = 4096;
/// Compiled-size cap per rule (a pathological pattern is an error, not a memory spike).
const SIZE_LIMIT: usize = 1 << 20;

#[derive(Clone)]
pub struct Rule {
    role: Role,
    re: Regex,
    /// Drawn only in [`Profile::Rich`]. Always true for [`Role::rich_only`] roles.
    rich_only: bool,
    /// Matched once, where a command begins ([`command_start`]).
    command: bool,
}

impl Rule {
    pub fn new(role: Role, pattern: &str) -> Result<Rule, String> {
        if pattern.is_empty() {
            return Err("empty pattern".into());
        }
        if pattern.len() > MAX_PATTERN {
            return Err(format!("pattern longer than {MAX_PATTERN} bytes"));
        }
        let re = RegexBuilder::new(pattern)
            .size_limit(SIZE_LIMIT)
            .dfa_size_limit(SIZE_LIMIT)
            .build()
            .map_err(|e| e.to_string())?;
        if re.is_match("") {
            return Err("pattern matches empty text".into());
        }
        Ok(Rule {
            role,
            re,
            rich_only: role.rich_only(),
            command: false,
        })
    }

    /// A rule of the user's: a word or phrase as it is, or a pattern, in any case, drawn in every profile. A word
    /// stands alone ("BGP" isn't found in "BGPv4x"); for a part of a word there are patterns.
    pub fn own(role: Role, text: &str, pattern: bool) -> Result<Rule, String> {
        let re = if pattern {
            format!("(?i){text}")
        } else {
            let edge = |c: Option<char>| {
                let word = c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                if word { r"\b" } else { "" }
            };
            let (a, b) = (edge(text.chars().next()), edge(text.chars().next_back()));
            format!("(?i){a}{}{b}", regex::escape(text))
        };
        if text.is_empty() {
            return Err("empty pattern".into());
        }
        let mut rule = Rule::new(role, &re)?;
        rule.rich_only = false;
        Ok(rule)
    }

    pub fn role(&self) -> Role {
        self.role
    }

    /// Where `line` has the first match, in its first [`MAX_LINE`] bytes.
    pub fn find(&self, line: &str) -> Option<std::ops::Range<usize>> {
        let line = truncate_on_boundary(line, MAX_LINE);
        self.re.find(line).map(|m| m.range())
    }
}

/// A rules-file line that was skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadLine {
    pub line: usize,
    pub reason: String,
}

impl fmt::Display for BadLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.reason)
    }
}

pub struct RuleSet {
    pub name: String,
    rules: Vec<Rule>,
}

const ERROR_WORDS: &str = r"(?i)\b(?:errors?|err|fail(?:ed|ure|ures|s)?|fatal|critical|crit|emerg(?:ency)?|alert|denied|refused|rejected|unreachable|timed?[ -]?out|panic(?:ked)?|exception|abort(?:ed)?|invalid|corrupt(?:ed)?|unauthori[sz]ed|forbidden|segfault|oom|out of memory|err-disabled|crashloopbackoff)\b";
/// A link, protocol or neighbour going down, said as a state change (a bare "down" in prose stays plain).
const STATE_DOWN: &str = r"(?i)\b(?:changed state to|link is|is now|is|went|neighbou?r \S+) down\b";
/// The same for coming up. In the Standard profile these phrases are the only success colour.
const STATE_UP: &str = r"(?i)\b(?:changed state to|link is|is now|is|went) up\b";
const WARNING_WORDS: &str = r"(?i)\b(?:warn(?:ing|ings|s)?|deprecated|degraded|retry(?:ing)?|retries|retransmit(?:ted|s)?|flapp?(?:ing|ed)?|unstable|expir(?:ed|es|ing)|mismatch(?:ed)?|duplicate|congest(?:ed|ion)?|discard(?:ed|s)?)\b";
const SUCCESS_WORDS: &str = r"(?i)\b(?:ok|okay|success(?:ful|fully)?|succeeded|up|active|established|connected|enabled|passed|completed?|running|healthy|online|ready|accepted|full)\b";
const IPV4: &str = r"\b(?:(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])(?:/(?:3[0-2]|[12]?[0-9]))?\b";
const IPV6: &str = r"(?i)(?:\b(?:[0-9a-f]{1,4}:){7}[0-9a-f]{1,4}\b|\b(?:[0-9a-f]{1,4}:){1,6}:(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,5})?\b|::(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})\b)(?:/(?:12[0-8]|1[01][0-9]|[1-9]?[0-9]))?";
const MAC: &str =
    r"(?i)\b(?:[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}|[0-9a-f]{4}\.[0-9a-f]{4}\.[0-9a-f]{4})\b";
const URL: &str = r#"\bhttps?://[^\s<>"'`]+"#;
const INTERFACE: &str = r"(?i)\b(?:(?:gigabit|tengigabit|fortygigabit|hundredgig|twentyfivegig)?ethernet|gi|te|fa|fo|hu|twe|et|eth|xe|ge|ae|po|port-channel|vl|vlan|lo|loopback|tu|tunnel|se|serial|mgmt|bond|ens|enp|eno|wlan|irb|reth)[0-9]+(?:[/:][0-9]+)*(?:\.[0-9]+)?\b";
const ISO_TIME: &str = r"\b[0-9]{4}-[0-9]{2}-[0-9]{2}[T ][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?(?:Z|[+-][0-9]{2}:?[0-9]{2})?\b";
const SYSLOG_TIME: &str = r"\b(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) +[0-9]{1,2} [0-9]{2}:[0-9]{2}:[0-9]{2}\b";

/// Words that begin a line of a configuration, Cisco IOS and what looks like it (IOS XE, NX-OS, Arista EOS).
const CISCO: [&str; 4] = [
    r"^(?:hostname|interface|router (?:ospfv?3?|bgp|eigrp|rip|isis)|vlan|network|neighbor|area|redistribute|passive-interface|router-id|default-information|encapsulation|channel-group|description|(?:exit-)?address-family|vrf (?:definition|forwarding|context|member)|remote-as|auto-summary|maximum-paths|summary-address|aggregate-address)\b",
    r"^(?:ip(?:v6)?) (?:address|route|access-list|access-group|traffic-filter|ospf|nat|helper-address|prefix-list|vrf|routing|unicast-routing|domain[- ]name|name-server|ssh|dhcp|pim|igmp|mtu|flow|http|default-gateway|enable)\b",
    r"^(?:switchport(?: (?:mode|access vlan|trunk(?: (?:allowed|native) vlan| encapsulation)?|port-security|voice vlan|nonegotiate))?|spanning-tree|storm-control|access-list|route-map|class-map|policy-map|service-policy|standby|vrrp|duplex|speed|mtu|bandwidth)\b",
    r"^(?:crypto|snmp-server|logging|ntp server|aaa|username|enable (?:secret|password)|line (?:vty|con|console|aux)|banner|feature|service|boot system|transport (?:input|output)|exec-timeout|login local|radius-server|tacacs-server)\b",
];
/// Huawei VRP.
const HUAWEI: [&str; 2] = [
    r"^(?:sysname|ospf|bgp|isis|peer|vlan batch|port (?:link-type|default vlan|trunk(?: allow-pass vlan| pvid vlan)?|hybrid(?: (?:pvid|tagged|untagged) vlan)?|link-mode)|eth-trunk|ip (?:route-static|vpn-instance|pool|binding vpn-instance)|acl(?: number| name| ipv6)?|rule|stp|import-route|preference)\b",
    r"^(?:traffic-(?:filter|policy|classifier|behavior)|user-interface(?: (?:vty|con))?|local-user|authentication-mode|user privilege|snmp-agent|info-center|ntp-service|stelnet|ssh user|dhcp (?:enable|select)|gateway-list|dns-list|lldp enable|undo portswitch|portswitch)\b",
];
/// Juniper Junos: `set` lines, and the same words before a brace.
const JUNOS: [&str; 3] = [
    r"^(?:set|edit|deactivate|activate|show configuration) (?:system|interfaces|protocols|routing-options|routing-instances|policy-options|firewall|security|vlans|chassis|snmp|groups|applications|class-of-service|access|forwarding-options|services)\b",
    r"^(?:system|interfaces|protocols|routing-options|routing-instances|policy-options|firewall|security|vlans|chassis|snmp|class-of-service|forwarding-options|unit [0-9]+|family [a-z0-9-]+|area [0-9.]+|(?:group|neighbor|policy-statement|term|filter|vlan-id|zones?) ?\S*) \{",
    r"\b(?:family (?:inet6?|mpls|iso|ethernet-switching|bridge|ccc)|policy-statement|prefix-list|peer-as|local-as|autonomous-system|router-id|next-hop|vlan-id|host-name|native-vlan-id|then (?:accept|reject|discard|next term))\b",
];
/// Interface names that [`INTERFACE`] doesn't know: Junos (`ge-0/0/1.0`) and Huawei (`XGigabitEthernet0/0/1`, `Vlanif10`).
const INTERFACE_MORE: &str = r"(?i)\b(?:(?:ge|xe|et|fe|so|gr|st|lt)-[0-9]+/[0-9]+/[0-9]+(?::[0-9]+)?|(?:xgigabitethernet|gigabitethernet|meth|eth-trunk|vlanif|vbdif|nve|(?:10|25|40|100)ge|hundredgige|tengige|bundle-ether|port-channel|loopback|vlan|tunnel) ?[0-9]+(?:/[0-9]+)*)(?:\.[0-9]+)?\b";

/// Where the command of a line begins: after its indent and, if there is one, a device's prompt (`R1(config-if)#`,
/// `user@mx1#`, `<HUAWEI>`, `[~HUAWEI-ospf-1]`).
fn command_start(line: &str) -> usize {
    /// A prompt is no longer than this.
    const PROMPT: usize = 100;
    let b = line.as_bytes();
    let skip = |mut i: usize| {
        while b.get(i) == Some(&b' ') {
            i += 1;
        }
        i
    };
    let start = skip(0);
    let close = match b.get(start) {
        Some(b'<') => b'>',
        Some(b'[') => b']',
        _ => b'#',
    };
    for (i, c) in b.iter().enumerate().skip(start).take(PROMPT) {
        match c {
            c if *c == close || (close == b'#' && *c == b'>') => {
                // A `#` in front is a comment, and it isn't in the middle of a word.
                return if i > start { skip(i + 1) } else { start };
            }
            b' ' | b'"' | b'=' => break,
            _ => {}
        }
    }
    start
}

impl RuleSet {
    fn built_in(name: &str, rules: &[(Role, &str, Tier)]) -> RuleSet {
        RuleSet {
            name: name.into(),
            rules: rules
                .iter()
                .map(|(role, p, tier)| {
                    let mut r = Rule::new(*role, p).expect("built-in rule compiles");
                    r.rich_only |= *tier == R;
                    r
                })
                .collect(),
        }
    }

    /// Errors, warnings, success words, addresses and URLs: useful on every host.
    pub fn generic() -> RuleSet {
        RuleSet::built_in(
            "Generic",
            &[
                (Role::Error, ERROR_WORDS, S),
                (Role::Warning, WARNING_WORDS, S),
                (Role::Success, STATE_UP, S),
                (Role::Success, SUCCESS_WORDS, R),
                (Role::Url, URL, R),
                (Role::Address, MAC, R),
                (Role::Address, IPV4, R),
                (Role::Address, IPV6, R),
            ],
        )
    }

    /// Network devices: the generic set plus vendor severities, interface names and link/protocol states.
    pub fn network() -> RuleSet {
        RuleSet::built_in(
            "Network devices",
            &[
                // A zero count ("0 input errors", "0 drops") is health, not an alarm: it wins before the error words.
                (
                    Role::Muted,
                    r"(?i)\b0 (?:input |output |crc |frame )?(?:errors?|drops?|discards?|failures?)\b",
                    S,
                ),
                // Cisco IOS/IOS-XE/NX-OS and Arista EOS syslog mnemonics `%FACILITY-SEVERITY-MNEMONIC`: severities
                // 0-3 (emergency..error) are errors, 4 a warning; 5-7 (notice..debug) stay plain.
                (
                    Role::Error,
                    r"%[A-Z][A-Z0-9_]*(?:-[A-Z0-9_]+)?-[0-3]-[A-Z0-9_]+\b",
                    S,
                ),
                (
                    Role::Warning,
                    r"%[A-Z][A-Z0-9_]*(?:-[A-Z0-9_]+)?-4-[A-Z0-9_]+\b",
                    S,
                ),
                (
                    Role::Error,
                    r"(?i)\b(?:administratively down|line protocol is down|notconnect|err-disabled|active\(?[0-9]*\)?\s+0)\b",
                    S,
                ),
                (Role::Error, STATE_DOWN, S),
                (Role::Error, ERROR_WORDS, S),
                (
                    Role::Warning,
                    r"(?i)\b(?:init|exstart|exchange|loading|opensent|openconfirm|half-duplex)\b",
                    S,
                ),
                (Role::Warning, WARNING_WORDS, S),
                (Role::Success, STATE_UP, S),
                (Role::Success, r"(?i)\bestablished\b", S),
                // OSPF adjacency, upper case as IOS prints it ("Full Duplex" stays plain).
                (Role::Success, r"\bFULL(?:/(?:DR|BDR|DROTHER))?\b", S),
                (Role::Success, r"(?i)\b(?:connected|forwarding)\b", R),
                (Role::Success, SUCCESS_WORDS, R),
                (Role::Interface, INTERFACE, R),
                (Role::Url, URL, R),
                (Role::Address, MAC, R),
                (Role::Address, IPV4, R),
                (Role::Address, IPV6, R),
            ],
        )
    }

    /// Lines of a configuration, as they are typed or shown: Cisco IOS and its like, Juniper Junos, Huawei VRP. Only in
    /// [`Profile::Rich`], and only where a command begins, so that prose with the same words stays plain. Values
    /// (addresses, interface names) keep the colours of [`RuleSet::network`], which goes before this set.
    pub fn configuration() -> RuleSet {
        let mut rules = Vec::new();
        let mut add = |role, pattern: &str, command| {
            let mut r = Rule::new(role, pattern).expect("built-in rule compiles");
            (r.rich_only, r.command) = (true, command);
            rules.push(r);
        };
        // The separator of IOS, and its comments.
        add(Role::Muted, r"^!(?: .*)?$", true);
        add(Role::Success, r"^(?:no|undo) shutdown\b", true);
        add(Role::Error, r"^(?:shutdown|disable;)\s*$", true);
        // What is taken away: the word that does it, and what it does it to.
        let gone = r"^(?:no|undo|default|delete|deactivate) (?:ip|ipv6|interface|interfaces|router|vlans?|network|neighbor|peer|area|switchport|port|spanning-tree|stp|access-list|acl|rule|route-map|service|snmp-server|snmp-agent|logging|aaa|protocols|policy-options|firewall|security|system|routing-options|ospf|bgp|isis|channel-group|eth-trunk|description|vrf|crypto|portswitch)\b(?: (?:address|route-static|route|access-group|vlan|unit)\b)?";
        add(Role::Warning, gone, true);
        // Huawei first: "ip route-static" is more than "ip route".
        for p in HUAWEI.iter().chain(&CISCO).chain(&JUNOS[..2]) {
            add(Role::Url, p, true);
        }
        add(Role::Url, JUNOS[2], false);
        // Access lists; "permit" and "deny" are words of these only.
        add(Role::Success, r"\bpermit\b", false);
        add(Role::Error, r"\bdeny\b", false);
        add(Role::Interface, INTERFACE_MORE, false);
        RuleSet {
            name: "Network configuration".into(),
            rules,
        }
    }

    /// Linux syslog / journal: the generic set plus quiet timestamps and sign-in outcomes.
    pub fn syslog() -> RuleSet {
        RuleSet::built_in(
            "Linux syslog",
            &[
                (Role::Error, ERROR_WORDS, S),
                (Role::Warning, WARNING_WORDS, S),
                (
                    Role::Success,
                    r"\bAccepted (?:publickey|password|keyboard-interactive(?:/pam)?|gssapi-with-mic)\b",
                    S,
                ),
                (Role::Success, STATE_UP, S),
                (Role::Success, SUCCESS_WORDS, R),
                (Role::Muted, ISO_TIME, S),
                (Role::Muted, SYSLOG_TIME, S),
                (Role::Url, URL, R),
                (Role::Address, MAC, R),
                (Role::Address, IPV4, R),
                (Role::Address, IPV6, R),
            ],
        )
    }

    /// A rules file: `role  regex` per line (`error  (?i)\bpanic\b`), `#` comments, blank lines ignored. Bad lines
    /// are skipped and returned with their 1-based line number.
    pub fn parse(name: &str, text: &str) -> (RuleSet, Vec<BadLine>) {
        let mut rules = Vec::new();
        let mut bad = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fail = |reason: String| BadLine {
                line: i + 1,
                reason,
            };
            let Some((role, pattern)) = line.split_once(char::is_whitespace) else {
                bad.push(fail("expected `role  pattern`".into()));
                continue;
            };
            let Some(role) = Role::parse(role) else {
                bad.push(fail(format!(
                    "unknown role `{role}` (error, warning, success, address, interface, url, muted)"
                )));
                continue;
            };
            if rules.len() >= MAX_RULES {
                bad.push(fail(format!("more than {MAX_RULES} rules")));
                continue;
            }
            match Rule::new(role, pattern.trim()) {
                Ok(r) => rules.push(r),
                Err(e) => bad.push(fail(e)),
            }
        }
        (
            RuleSet {
                name: name.into(),
                rules,
            },
            bad,
        )
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// Matches lines against one or more rule sets. User rules are added first, so they win over built-ins.
pub struct Highlighter {
    rules: Vec<Rule>,
}

impl Highlighter {
    /// Every rule of `sets` (the [`Profile::Rich`] view).
    pub fn new(sets: impl IntoIterator<Item = RuleSet>) -> Highlighter {
        Highlighter::with_profile(sets, Profile::Rich)
    }

    /// Only the rules `profile` draws: none for Off; Standard leaves out [`Role::rich_only`] roles and the generic
    /// success words.
    pub fn with_profile(sets: impl IntoIterator<Item = RuleSet>, profile: Profile) -> Highlighter {
        let mut rules: Vec<Rule> = match profile {
            Profile::Off => Vec::new(),
            Profile::Standard => sets
                .into_iter()
                .flat_map(|s| s.rules)
                .filter(|r| !r.rich_only)
                .collect(),
            Profile::Rich => sets.into_iter().flat_map(|s| s.rules).collect(),
        };
        rules.truncate(MAX_RULES);
        Highlighter { rules }
    }

    /// `own` first, so they win, then what `profile` draws of `sets`.
    pub fn with_own(
        own: Vec<Rule>,
        sets: impl IntoIterator<Item = RuleSet>,
        profile: Profile,
    ) -> Highlighter {
        let mut rules = own;
        rules.truncate(MAX_OWN);
        rules.extend(Highlighter::with_profile(sets, profile).rules);
        rules.truncate(MAX_RULES);
        Highlighter { rules }
    }

    /// The spans of `line`, written into `out` (cleared first; reuse it across lines and frames). Spans are sorted,
    /// never overlap, and always fall on UTF-8 boundaries. On overlap the rule listed first wins; then the earlier
    /// start.
    pub fn spans(&self, line: &str, out: &mut Vec<Span>) {
        out.clear();
        let line = truncate_on_boundary(line, MAX_LINE);
        if line.is_empty() {
            return;
        }
        // Not looked for unless a rule asks.
        let mut command = None;
        for rule in &self.rules {
            let from = match rule.command {
                true => *command.get_or_insert_with(|| command_start(line)),
                false => 0,
            };
            // A rule for the beginning of a command has at most one match, so its loop ends after it.
            for m in rule.re.find_iter(&line[from..]) {
                if m.is_empty() {
                    continue;
                }
                let (start, end) = (from + m.start(), from + m.end());
                // Earlier rules own their bytes: skip anything that overlaps an existing span.
                if out.iter().any(|s| start < s.end && s.start < end) {
                    continue;
                }
                let at = out.partition_point(|s| s.start < start);
                out.insert(
                    at,
                    Span {
                        start,
                        end,
                        role: rule.role,
                    },
                );
            }
        }
    }
}

/// The colour each role is drawn in for one terminal palette, resolved once when the palette is set (ENV_COLOUR_R1
/// §4.3-4.5). `None` means "not drawn": the text keeps the default foreground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleColours([Option<u32>; 7]);

/// Minimum contrast of a drawn role against the terminal background (body text, WCAG AA).
pub const ROLE_MIN_CONTRAST: f64 = 4.5;
/// Minimum contrast of the derived muted colour (timestamps are read to correlate events).
pub const MUTED_MIN_CONTRAST: f64 = 5.0;

impl RoleColours {
    /// `ansi` is the scheme's 16 colours, `fg`/`bg` its default foreground and background (`0xRRGGBB`).
    /// Each role takes its ANSI index (Error 9, Warning 3, Success 2, Address 6, Interface 5, Url 4); below
    /// [`ROLE_MIN_CONTRAST`] it tries the other half of the pair (normal ↔ bright), then gives up (not drawn).
    /// Muted is never ANSI 8: it is `fg` mixed towards `bg`, 65 % `fg` first, raised in 5 % steps until it holds
    /// [`MUTED_MIN_CONTRAST`] (at worst it equals `fg`, which is then "not drawn").
    pub fn resolve(ansi: &[u32; 16], fg: u32, bg: u32) -> RoleColours {
        let pick = |index: usize| {
            let pair = if index < 8 { index + 8 } else { index - 8 };
            [index, pair]
                .into_iter()
                .map(|i| ansi[i])
                .find(|&c| contrast_ratio(c, bg) >= ROLE_MIN_CONTRAST && c != fg)
        };
        let muted = (0..=7)
            .map(|step| mix(fg, bg, 0.65 + 0.05 * f64::from(step)))
            .find(|&c| contrast_ratio(c, bg) >= MUTED_MIN_CONTRAST)
            .filter(|&c| c != fg);
        RoleColours([pick(9), pick(3), pick(2), pick(6), pick(5), pick(4), muted])
    }

    pub fn get(&self, role: Role) -> Option<u32> {
        self.0[role as usize]
    }
}

/// `weight` of `a` and the rest of `b`, per channel in sRGB.
fn mix(a: u32, b: u32, weight: f64) -> u32 {
    let w = weight.clamp(0.0, 1.0);
    let ch = |shift: u32| {
        let (x, y) = (
            f64::from((a >> shift) & 0xff),
            f64::from((b >> shift) & 0xff),
        );
        ((x * w + y * (1.0 - w)).round() as u32).min(255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// WCAG 2.x contrast ratio of two `0xRRGGBB` colours (same formula as the terminal palette tests).
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let lum = |c: u32| {
        let lin = |v: u32| {
            let s = f64::from(v & 0xff) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c >> 16) + 0.7152 * lin(c >> 8) + 0.0722 * lin(c)
    };
    let (la, lb) = (lum(a), lum(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn truncate_on_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(h: &Highlighter, line: &str) -> Vec<(String, Role)> {
        let mut out = Vec::new();
        h.spans(line, &mut out);
        out.iter()
            .map(|s| (line[s.start..s.end].to_string(), s.role))
            .collect()
    }

    #[test]
    fn errors_warnings_and_success_words_are_coloured() {
        let h = Highlighter::new([RuleSet::generic()]);
        assert_eq!(
            roles(&h, "backup failed: permission denied"),
            [
                ("failed".into(), Role::Error),
                ("denied".into(), Role::Error)
            ]
        );
        assert_eq!(
            roles(&h, "WARNING: disk degraded, retrying"),
            [
                ("WARNING".into(), Role::Warning),
                ("degraded".into(), Role::Warning),
                ("retrying".into(), Role::Warning)
            ]
        );
        assert_eq!(
            roles(&h, "service nginx is up and running: OK"),
            [
                // A state change is coloured as the phrase (ENV_COLOUR_R1 §4.6).
                ("is up".into(), Role::Success),
                ("running".into(), Role::Success),
                ("OK".into(), Role::Success)
            ]
        );
        // Whole words only: no colour inside other words.
        assert!(roles(&h, "terror upload okapi setup").is_empty());
    }

    #[test]
    fn addresses_macs_and_urls() {
        let h = Highlighter::new([RuleSet::generic()]);
        assert_eq!(
            roles(
                &h,
                "from 192.0.2.30/24 via 2001:db8::1 mac 00:1a:2b:3c:4d:5e see https://example.com/x"
            ),
            [
                ("192.0.2.30/24".into(), Role::Address),
                ("2001:db8::1".into(), Role::Address),
                ("00:1a:2b:3c:4d:5e".into(), Role::Address),
                ("https://example.com/x".into(), Role::Url),
            ]
        );
        // 999 is not an octet.
        assert!(
            !roles(&h, "build 999.1.1.1")
                .iter()
                .any(|(t, _)| t.contains("999"))
        );
    }

    #[test]
    fn network_set_marks_interfaces_and_link_states() {
        let h = Highlighter::new([RuleSet::network()]);
        let r = roles(&h, "GigabitEthernet0/1 is up, line protocol is up");
        assert_eq!(r[0], ("GigabitEthernet0/1".into(), Role::Interface));
        assert!(
            r.iter()
                .filter(|(t, _)| t == "up")
                .all(|(_, role)| *role == Role::Success)
        );
        let down = roles(&h, "Gi0/2 is administratively down, line protocol is down");
        assert!(down.contains(&("administratively down".into(), Role::Error)));
        assert!(down.contains(&("line protocol is down".into(), Role::Error)));
        assert!(
            roles(&h, "Neighbor 192.0.2.1 FULL/DR").contains(&("FULL/DR".into(), Role::Success))
        );
    }

    #[test]
    fn cisco_and_arista_severities_colour_by_level() {
        let h = Highlighter::new([RuleSet::network()]);
        let first = |line: &str| roles(&h, line).first().cloned();
        assert_eq!(
            first("%LINK-3-UPDOWN: Interface Gi0/1, changed state to down"),
            Some(("%LINK-3-UPDOWN".into(), Role::Error))
        );
        assert_eq!(
            first("%SYS-2-MALLOCFAIL: Memory allocation of 65536 bytes failed"),
            Some(("%SYS-2-MALLOCFAIL".into(), Role::Error))
        );
        assert_eq!(
            first("%OSPF-4-ERRRCV: Received invalid packet"),
            Some(("%OSPF-4-ERRRCV".into(), Role::Warning))
        );
        // A sub-facility (`%FAC-SUB-SEV-MNEMONIC`) is read the same way.
        assert_eq!(
            first("%STP-SW-3-LOOP: loop detected"),
            Some(("%STP-SW-3-LOOP".into(), Role::Error))
        );
        // Notice (5) and below are not coloured as a whole tag.
        assert!(
            !roles(
                &h,
                "%LINEPROTO-5-UPDOWN: Line protocol on Interface Vlan10, changed state to up"
            )
            .iter()
            .any(|(t, _)| t.starts_with('%'))
        );
        // A percent sign in prose is not a tag.
        assert!(
            roles(&h, "CPU at 95% -3- idle")
                .iter()
                .all(|(t, _)| !t.starts_with('%'))
        );
    }

    #[test]
    fn earlier_rules_win_and_spans_never_overlap() {
        let (user, bad) = RuleSet::parse("mine", "success  (?i)\\bfailed over\\b\n");
        assert!(bad.is_empty());
        let h = Highlighter::new([user, RuleSet::generic()]);
        assert_eq!(
            roles(&h, "link failed over to standby"),
            [("failed over".into(), Role::Success)]
        );
        let mut out = Vec::new();
        h.spans("error error 192.0.2.1 failed ok warning", &mut out);
        for w in out.windows(2) {
            assert!(w[0].end <= w[1].start, "{out:?}");
        }
    }

    #[test]
    fn rules_file_reports_bad_lines_and_keeps_the_rest() {
        let text = "# my rules\n\nerror  \\bOOPS\\b\npurple  x\nwarning  (unclosed\nwarning\nsuccess  a*\nwarning  \\bslow\\b\n";
        let (set, bad) = RuleSet::parse("mine", text);
        assert_eq!(set.len(), 2);
        let lines: Vec<usize> = bad.iter().map(|b| b.line).collect();
        assert_eq!(lines, [4, 5, 6, 7]);
        assert!(
            bad[0]
                .to_string()
                .starts_with("line 4: unknown role `purple`")
        );
        assert!(bad[3].reason.contains("empty"), "{:?}", bad[3]);
        let h = Highlighter::new([set]);
        assert_eq!(
            roles(&h, "OOPS so slow"),
            [("OOPS".into(), Role::Error), ("slow".into(), Role::Warning)]
        );
    }

    #[test]
    fn long_and_unicode_lines_are_bounded_and_split_on_char_boundaries() {
        let h = Highlighter::new([RuleSet::generic()]);
        let line = format!("{} error", "é".repeat(MAX_LINE));
        let mut out = Vec::new();
        h.spans(&line, &mut out);
        assert!(out.is_empty(), "the match is past the cap");
        let line = "Ошибка: error — ok ✓";
        h.spans(line, &mut out);
        for s in &out {
            assert!(line.is_char_boundary(s.start) && line.is_char_boundary(s.end));
        }
        assert_eq!(roles(&h, line).len(), 2);
    }

    #[test]
    fn caps_are_enforced() {
        assert!(Rule::new(Role::Error, &"a".repeat(MAX_PATTERN + 1)).is_err());
        let many: String = (0..MAX_RULES + 5)
            .map(|i| format!("error  \\bw{i}\\b\n"))
            .collect();
        let (set, bad) = RuleSet::parse("many", &many);
        assert_eq!(set.len(), MAX_RULES);
        assert_eq!(bad.len(), 5);
    }

    #[test]
    fn profiles_choose_how_much_is_drawn() {
        let line = "%LINK-3-UPDOWN: Interface Gi0/1, changed state to down from 192.0.2.1 see https://x.example ok";
        let all = || [RuleSet::network(), RuleSet::syslog()];
        let off = Highlighter::with_profile(all(), Profile::Off);
        assert!(roles(&off, line).is_empty());

        let standard = Highlighter::with_profile(all(), Profile::Standard);
        let r = roles(&standard, line);
        assert!(r.contains(&("%LINK-3-UPDOWN".into(), Role::Error)), "{r:?}");
        assert!(
            r.contains(&("changed state to down".into(), Role::Error)),
            "{r:?}"
        );
        // No address, interface or URL hue, and the generic "ok" is not success, in Standard.
        assert!(r.iter().all(|(_, role)| !role.rich_only()), "{r:?}");
        assert!(!r.iter().any(|(t, _)| t == "ok"), "{r:?}");

        let rich = Highlighter::with_profile(all(), Profile::Rich);
        let r = roles(&rich, line);
        for role in [Role::Address, Role::Interface, Role::Url, Role::Success] {
            assert!(
                r.iter().any(|(_, x)| *x == role),
                "{role:?} missing in Rich: {r:?}"
            );
        }
        // A user's rules-file address rule is still a Rich-only role.
        let (user, _) = RuleSet::parse("mine", "address  \\bcore-sw-[0-9]+\\b\n");
        let r = roles(
            &Highlighter::with_profile([user], Profile::Standard),
            "core-sw-1",
        );
        assert!(r.is_empty(), "{r:?}");
    }

    #[test]
    fn routine_words_are_not_alarms_any_more() {
        let h =
            Highlighter::with_profile([RuleSet::network(), RuleSet::syslog()], Profile::Standard);
        for line in [
            "*  2 vty 0     admin      idle                 00:00:00",
            "Gi0/2               Altn BLK 4         128.2    P2p blocked",
            "nginx: [notice] signal process started",
            "  0 input errors, 0 CRC, 0 frame",
            "packets dropped by policy: 0",
            "scroll down to see the full table",
        ] {
            let r = roles(&h, line);
            assert!(
                r.iter().all(|(_, role)| *role == Role::Muted),
                "{line:?} → {r:?}"
            );
        }
    }

    // ANSI 0-15 of three classic schemes and the bundled "MyXterm Night", for the contrast guard (§8.6).
    const XTERM: [u32; 16] = [
        0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x0000EE, 0xCD00CD, 0x00CDCD, 0xE5E5E5, 0x7F7F7F,
        0xFF0000, 0x00FF00, 0xFFFF00, 0x5C5CFF, 0xFF00FF, 0x00FFFF, 0xFFFFFF,
    ];
    const VGA: [u32; 16] = [
        0x000000, 0xAA0000, 0x00AA00, 0xAA5500, 0x0000AA, 0xAA00AA, 0x00AAAA, 0xAAAAAA, 0x555555,
        0xFF5555, 0x55FF55, 0xFFFF55, 0x5555FF, 0xFF55FF, 0x55FFFF, 0xFFFFFF,
    ];
    const SOLARIZED_DARK: [u32; 16] = [
        0x073642, 0xDC322F, 0x859900, 0xB58900, 0x268BD2, 0xD33682, 0x2AA198, 0xEEE8D5, 0x002B36,
        0xCB4B16, 0x586E75, 0x657B83, 0x839496, 0x6C71C4, 0x93A1A1, 0xFDF6E3,
    ];
    const NIGHT: [u32; 16] = [
        0x232A35, 0xEF7B72, 0x7FCB8A, 0xE3BE6C, 0x6FA8F5, 0xC792E0, 0x55C4C8, 0xBAC3CF, 0x6E7A8C,
        0xFF9C91, 0xA2E3AA, 0xF6D58E, 0x98C3FF, 0xDDB3F2, 0x86DEE0, 0xF3F6FA,
    ];

    #[test]
    fn every_drawn_role_is_readable_in_every_scheme() {
        let mut schemes: Vec<(&str, [u32; 16], u32, u32)> = vec![
            ("xterm", XTERM, 0xE5E5E5, 0x000000),
            ("vga", VGA, 0xAAAAAA, 0x000000),
            ("solarized-dark", SOLARIZED_DARK, 0x839496, 0x002B36),
            ("night", NIGHT, 0xDCE2EA, 0x0E0F12),
        ];
        // TERM-126: every scheme a user can pick in Settings → Terminal, not only Night.
        for s in myxterm_terminal::Scheme::ALL {
            let p = s.palette();
            schemes.push((s.name(), p.ansi, p.foreground, p.background));
        }
        for (name, ansi, fg, bg) in schemes {
            let t = RoleColours::resolve(&ansi, fg, bg);
            for role in Role::ALL {
                if let Some(c) = t.get(role) {
                    let min = if role == Role::Muted {
                        MUTED_MIN_CONTRAST
                    } else {
                        ROLE_MIN_CONTRAST
                    };
                    let r = contrast_ratio(c, bg);
                    assert!(r >= min, "{name} {role:?} #{c:06X} = {r:.2}");
                    assert_ne!(c, fg, "{name} {role:?} drawn in the default colour");
                }
            }
        }
    }

    /// TERM-126: the guard can only pass by not drawing a role, so for the bundled schemes it must also draw them:
    /// errors, warnings, state changes and quiet timestamps keep a colour of their own in every scheme a user can
    /// pick (the guard never has to give up on them).
    #[test]
    fn every_bundled_scheme_draws_the_standard_roles() {
        for s in myxterm_terminal::Scheme::ALL {
            let p = s.palette();
            let t = RoleColours::resolve(&p.ansi, p.foreground, p.background);
            for role in [Role::Error, Role::Warning, Role::Success, Role::Muted] {
                assert!(t.get(role).is_some(), "{} draws no {role:?}", s.name());
            }
        }
    }

    #[test]
    fn the_guard_falls_back_then_gives_up() {
        // Night: the spec's mapping as is (ENV_COLOUR_R1 §4.3 table).
        let night = RoleColours::resolve(&NIGHT, 0xDCE2EA, 0x0E0F12);
        assert_eq!(night.get(Role::Error), Some(0xFF9C91));
        assert_eq!(night.get(Role::Warning), Some(0xE3BE6C));
        assert_eq!(night.get(Role::Success), Some(0x7FCB8A));
        assert_eq!(night.get(Role::Url), Some(0x6FA8F5));
        assert_eq!(
            night.get(Role::Muted),
            Some(0x94989E),
            "derived, not ANSI 8"
        );
        // xterm: blue 2.2:1 and bright blue 4.4:1 both fail, so URLs are not drawn; bright red holds.
        let xterm = RoleColours::resolve(&XTERM, 0xE5E5E5, 0x000000);
        assert_eq!(xterm.get(Role::Url), None);
        assert_eq!(xterm.get(Role::Error), Some(0xFF0000));
        // VGA: magenta 3.3:1 falls back to bright magenta.
        let vga = RoleColours::resolve(&VGA, 0xAAAAAA, 0x000000);
        assert_eq!(vga.get(Role::Interface), Some(0xFF55FF));
        // Solarized: its bright black is 1.3:1, so Muted is derived from its own fg/bg instead.
        let sol = RoleColours::resolve(&SOLARIZED_DARK, 0x839496, 0x002B36);
        assert_ne!(sol.get(Role::Muted), Some(0x002B36));
    }

    #[test]
    fn syslog_set_mutes_timestamps() {
        let h = Highlighter::new([RuleSet::syslog()]);
        let r = roles(
            &h,
            "Nov 28 09:14:02 db03 kernel: Out of memory: Killed process 4242",
        );
        assert_eq!(r[0], ("Nov 28 09:14:02".into(), Role::Muted));
        // "Killed" alone is not an error word any more (§4.6: `kill` is routine); the OOM phrase is.
        assert!(r.contains(&("Out of memory".into(), Role::Error)), "{r:?}");
        assert_eq!(
            roles(&h, "2026-11-28T09:14:02Z ready")[0],
            ("2026-11-28T09:14:02Z".into(), Role::Muted)
        );
    }

    /// HL-001: the user's rules win, in any case, whole words, and in the Standard profile too.
    #[test]
    fn own_rules_come_first() {
        let own = vec![
            Rule::own(Role::Success, "connection refused", false).expect("phrase"),
            Rule::own(Role::Address, "BGP", false).expect("word"),
            Rule::own(Role::Muted, r"rack\d+", true).expect("pattern"),
            Rule::own(Role::Url, "a+b (x)", false).expect("signs"),
        ];
        let h = Highlighter::with_own(own, [RuleSet::network()], Profile::Standard);
        let found = |line: &str| {
            let mut out = Vec::new();
            h.spans(line, &mut out);
            (out.iter())
                .map(|s| (line[s.start..s.end].to_owned(), s.role))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found("bgp: Connection Refused by RACK12"),
            [
                ("bgp".to_owned(), Role::Address),
                ("Connection Refused".to_owned(), Role::Success),
                ("RACK12".to_owned(), Role::Muted)
            ]
        );
        assert!(found("ebgpx").is_empty());
        assert_eq!(
            found("see a+b (x) here"),
            [("a+b (x)".to_owned(), Role::Url)]
        );
        assert!(Rule::own(Role::Error, "", false).is_err());
        assert!(Rule::own(Role::Error, "x*", true).is_err());
        assert!(Rule::own(Role::Error, "(", true).is_err());
        for role in Role::ALL {
            assert_eq!(Role::parse(role.name()), Some(role));
        }
    }
}
