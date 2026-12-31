//! Span density on a synthetic corpus (ENV_COLOUR_R1 §4.6, acceptance 8): how much of normal output gets coloured.
use myxterm_highlight::{Highlighter, Profile, Role, RuleSet};

const CORPUS: [(&str, &str); 3] = [
    ("cisco_show", include_str!("corpus/cisco_show.txt")),
    ("syslog", include_str!("corpus/syslog.txt")),
    ("linux_cmds", include_str!("corpus/linux_cmds.txt")),
];

fn per_100_lines(h: &Highlighter) -> (f64, Vec<(Role, usize)>) {
    let mut out = Vec::new();
    let (mut lines, mut total) = (0usize, 0usize);
    let mut by_role = std::collections::BTreeMap::new();
    for (_, text) in CORPUS {
        for line in text.lines() {
            lines += 1;
            h.spans(line, &mut out);
            total += out.len();
            for s in &out {
                *by_role.entry(s.role).or_insert(0usize) += 1;
            }
        }
    }
    (
        total as f64 * 100.0 / lines as f64,
        by_role.into_iter().collect(),
    )
}

fn app(profile: Profile) -> Highlighter {
    let sets = [
        RuleSet::network(),
        RuleSet::configuration(),
        RuleSet::syslog(),
    ];
    Highlighter::with_profile(sets, profile)
}

/// Before ENV_COLOUR_R1 (all rules, old word lists) this corpus had 160 spans / 100 lines: Error 29, Warning 7,
/// Success 38, Address 39, Interface 20, Url 2, Muted 27. The numbers after are printed by this test.
#[test]
fn standard_colours_far_less_than_rich() {
    let (standard, s_roles) = per_100_lines(&app(Profile::Standard));
    let (rich, r_roles) = per_100_lines(&app(Profile::Rich));
    eprintln!("standard: {standard:.0} spans / 100 lines, {s_roles:?}");
    eprintln!("rich:     {rich:.0} spans / 100 lines, {r_roles:?}");
    assert!(
        standard * 2.0 < rich,
        "standard {standard:.0} vs rich {rich:.0}"
    );
    assert!(s_roles.iter().all(|(role, _)| !role.rich_only()));
}

/// The sample log of the ENV_COLOUR_R1 before-shot (terminal-highlight-dark.png): in
/// Standard the problem lines carry the alarm colours and the healthy lines carry none.
#[test]
fn problem_lines_stand_out_in_standard() {
    let log = [
        (
            "Nov 28 09:14:02 fw-edge-01 kernel: eth0: link up, 10000 Mbps, full duplex",
            None,
        ),
        (
            "Nov 28 09:14:05 fw-edge-01 bgpd[812]: neighbor 192.0.2.1 Up, session established",
            Some(Role::Success),
        ),
        (
            "Nov 28 09:15:11 fw-edge-01 sshd[2231]: error: Failed password for invalid user admin from 198.51.100.7 port 51522 ssh2",
            Some(Role::Error),
        ),
        (
            "Nov 28 09:15:40 fw-edge-01 bgpd[812]: warning: neighbor 203.0.113.9 hold timer expired",
            Some(Role::Warning),
        ),
        (
            "%LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down",
            Some(Role::Error),
        ),
        (
            "%LINEPROTO-5-UPDOWN: Line protocol on Interface Vlan10, changed state to up",
            Some(Role::Success),
        ),
        (
            "Nov 28 09:16:02 fw-edge-01 ntpd[301]: synchronized to 192.0.2.123, stratum 2",
            None,
        ),
        (
            "Nov 28 09:16:30 fw-edge-01 nginx: upstream timed out (110: Connection timed out) while connecting to https://api.example/v1/health",
            Some(Role::Error),
        ),
        (
            "Nov 28 09:17:00 fw-edge-01 backup.sh: completed OK, 14 files, 2.1 MiB",
            None,
        ),
    ];
    let h = app(Profile::Standard);
    let mut out = Vec::new();
    for (line, loudest) in log {
        h.spans(line, &mut out);
        let alarm = out
            .iter()
            .map(|s| s.role)
            .filter(|r| *r != Role::Muted)
            .min(); // Error < Warning < Success in declaration order
        assert_eq!(alarm, loudest, "{line}");
    }
}

/// What the app draws of `line` in Rich, as text and role.
fn rich(line: &str) -> Vec<(&str, Role)> {
    let mut out = Vec::new();
    app(Profile::Rich).spans(line, &mut out);
    (out.iter())
        .map(|s| (&line[s.start..s.end], s.role))
        .collect()
}

/// Lines of configurations of the three vendors, plain and behind a prompt: the keyword, and the values after it.
#[test]
fn configurations_of_cisco_juniper_and_huawei_have_coloured_keywords() {
    use Role::{Address, Error, Interface, Muted, Success, Url, Warning};
    let cases: &[(&str, &[(&str, Role)])] = &[
        // Cisco IOS.
        (
            "interface GigabitEthernet0/1",
            &[("interface", Url), ("GigabitEthernet0/1", Interface)],
        ),
        (
            " ip address 192.0.2.1 255.255.255.0",
            &[
                ("ip address", Url),
                ("192.0.2.1", Address),
                ("255.255.255.0", Address),
            ],
        ),
        ("router ospf 1", &[("router ospf", Url)]),
        (
            " network 192.0.2.0 0.0.0.255 area 0",
            &[
                ("network", Url),
                ("192.0.2.0", Address),
                ("0.0.0.255", Address),
            ],
        ),
        (
            " switchport trunk allowed vlan 10,20",
            &[("switchport trunk allowed vlan", Url)],
        ),
        (" no ip address", &[("no ip address", Warning)]),
        (" no shutdown", &[("no shutdown", Success)]),
        (" shutdown", &[("shutdown", Error)]),
        ("!", &[("!", Muted)]),
        (
            "access-list 10 permit 192.0.2.0 0.0.0.255",
            &[
                ("access-list", Url),
                ("permit", Success),
                ("192.0.2.0", Address),
                ("0.0.0.255", Address),
            ],
        ),
        ("R1(config-if)#ip ospf cost 10", &[("ip ospf", Url)]),
        ("R1(config)# router bgp 65001", &[("router bgp", Url)]),
        // Huawei VRP.
        ("sysname HW-CORE-1", &[("sysname", Url)]),
        (
            "[~HUAWEI-GigabitEthernet0/0/1]undo shutdown",
            &[
                ("GigabitEthernet0/0/1", Interface),
                ("undo shutdown", Success),
            ],
        ),
        (
            "[HUAWEI-ospf-1-area-0.0.0.0] network 192.0.2.0 0.0.0.255",
            &[
                ("0.0.0.0", Address),
                ("network", Url),
                ("192.0.2.0", Address),
                ("0.0.0.255", Address),
            ],
        ),
        (
            "interface Vlanif10",
            &[("interface", Url), ("Vlanif10", Interface)],
        ),
        (
            " port trunk allow-pass vlan 10 20",
            &[("port trunk allow-pass vlan", Url)],
        ),
        (
            "ip route-static 0.0.0.0 0.0.0.0 192.0.2.254",
            &[
                ("ip route-static", Url),
                ("0.0.0.0", Address),
                ("0.0.0.0", Address),
                ("192.0.2.254", Address),
            ],
        ),
        (
            " rule 5 deny source 198.51.100.0 0.0.0.255",
            &[
                ("rule", Url),
                ("deny", Error),
                ("198.51.100.0", Address),
                ("0.0.0.255", Address),
            ],
        ),
        (
            "undo ip route-static 0.0.0.0 0",
            &[("undo ip route-static", Warning), ("0.0.0.0", Address)],
        ),
        // Juniper Junos.
        (
            "set interfaces ge-0/0/1 unit 0 family inet address 192.0.2.1/24",
            &[
                ("set interfaces", Url),
                ("ge-0/0/1", Interface),
                ("family inet", Url),
                ("192.0.2.1/24", Address),
            ],
        ),
        (
            "ops@mx1# set protocols ospf area 0.0.0.0 interface ge-0/0/1.0",
            &[
                ("set protocols", Url),
                ("0.0.0.0", Address),
                ("ge-0/0/1.0", Interface),
            ],
        ),
        ("    unit 0 {", &[("unit 0 {", Url)]),
        ("            then accept;", &[("then accept", Url)]),
        (
            "delete protocols bgp group ext",
            &[("delete protocols", Warning)],
        ),
    ];
    for (line, want) in cases {
        assert_eq!(rich(line), *want, "{line}");
    }
    // The quiet profile has none of it.
    let mut out = Vec::new();
    for (line, _) in cases {
        app(Profile::Standard).spans(line, &mut out);
        assert!(out.is_empty(), "{line}: {out:?}");
    }
}

/// The words are ordinary ones: in what Linux prints, and in what devices show, the new set adds next to nothing.
#[test]
fn configuration_words_stay_plain_elsewhere() {
    for line in [
        "the network is down for maintenance",
        "see the interface description below",
        "# network settings",
        "error in rule 5 of the list",
        "service: a line that begins like prose, area by area",
        "https://example.com/#interface",
        "x=#vlan",
    ] {
        let drawn = rich(line);
        let new = drawn.iter().filter(|(t, role)| {
            *role == Role::Url && !t.starts_with("http") || *role == Role::Interface
        });
        assert_eq!(
            new.count(),
            usize::from(line.starts_with("service")),
            "{line}: {drawn:?}"
        );
    }
    let only = Highlighter::with_profile([RuleSet::configuration()], Profile::Rich);
    let mut out = Vec::new();
    for (name, text) in CORPUS.iter().filter(|(n, _)| *n != "cisco_show") {
        let n: usize = text
            .lines()
            .map(|l| {
                only.spans(l, &mut out);
                out.len()
            })
            .sum();
        assert_eq!(n, 0, "{name}");
    }
}
