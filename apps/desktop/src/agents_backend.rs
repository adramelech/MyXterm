//! What an agent tab talks to (MCP-001 step 3c): the agent service in the app (step 3d), or the fake event source
//! that drives the tabs and cards before the service starts in the app (tests, and `MYXTERM_AGENTS_FAKE=1` in debug
//! builds for checking the real rendered app).

#[cfg(any(test, debug_assertions))]
use myxterm_agent_service::Event;
use myxterm_agent_service::{DecideError, Service, UserDecision};
#[cfg(any(test, debug_assertions))]
use std::cell::RefCell;

/// The service calls an agent tab makes. The service checks everything again; the UI never relies on itself alone.
pub(crate) trait Backend {
    fn card_presented(&self, request_id: &str, render: u64);
    fn card_hidden(&self, request_id: &str);
    fn decide(
        &self,
        request_id: &str,
        render: u64,
        decision: UserDecision,
    ) -> Result<(), DecideError>;
    /// The human's "Check the file": sign in, read the one file, disconnect.
    fn check_file(&self, request_id: &str, render: u64) -> Result<(), DecideError>;
    /// The human opened the content of the checked file.
    fn file_shown(&self, request_id: &str);
    fn pause_client(&self, client: &str);
}

/// The agent service in the app, shared with the endpoint (step 3d).
pub(crate) struct ServiceBackend(pub std::sync::Arc<Service>);

impl Backend for ServiceBackend {
    fn card_presented(&self, request_id: &str, render: u64) {
        self.0.card_presented(request_id, render);
    }
    fn card_hidden(&self, request_id: &str) {
        self.0.card_hidden(request_id);
    }
    fn decide(
        &self,
        request_id: &str,
        render: u64,
        decision: UserDecision,
    ) -> Result<(), DecideError> {
        self.0.decide(request_id, render, decision)
    }
    fn check_file(&self, request_id: &str, render: u64) -> Result<(), DecideError> {
        self.0.check_file(request_id, render)
    }
    fn file_shown(&self, request_id: &str) {
        self.0.file_shown(request_id);
    }
    fn pause_client(&self, client: &str) {
        self.0.pause_client(client);
    }
}

impl Backend for Service {
    fn card_presented(&self, request_id: &str, render: u64) {
        Service::card_presented(self, request_id, render);
    }
    fn card_hidden(&self, request_id: &str) {
        Service::card_hidden(self, request_id);
    }
    fn decide(
        &self,
        request_id: &str,
        render: u64,
        decision: UserDecision,
    ) -> Result<(), DecideError> {
        Service::decide(self, request_id, render, decision)
    }
    fn check_file(&self, request_id: &str, render: u64) -> Result<(), DecideError> {
        Service::check_file(self, request_id, render)
    }
    fn file_shown(&self, request_id: &str) {
        Service::file_shown(self, request_id);
    }
    fn pause_client(&self, client: &str) {
        Service::pause_client(self, client);
    }
}

/// One call the fake saw, in order. The fake exists in debug and test builds only.
#[cfg(any(test, debug_assertions))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Call {
    Presented(String, u64),
    Hidden(String),
    Decide(String, u64, UserDecision),
    Check(String, u64),
    Shown(String),
    Pause(String),
}

/// The fake event source: records every call, accepts every decision the UI sends unless told to refuse, and
/// answers an accepted decision with the request's end, as the service does.
#[cfg(any(test, debug_assertions))]
pub(crate) struct Fake {
    pub calls: RefCell<Vec<Call>>,
    pub refuse: RefCell<Option<DecideError>>,
    events: futures::channel::mpsc::UnboundedSender<Event>,
}

#[cfg(any(test, debug_assertions))]
impl Fake {
    pub(crate) fn new(events: futures::channel::mpsc::UnboundedSender<Event>) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            refuse: RefCell::new(None),
            events,
        }
    }

    /// Sends a service event as if the service had.
    pub(crate) fn send(&self, e: Event) {
        let _ = self.events.unbounded_send(e);
    }
}

#[cfg(any(test, debug_assertions))]
impl Backend for Fake {
    fn card_presented(&self, request_id: &str, render: u64) {
        self.calls
            .borrow_mut()
            .push(Call::Presented(request_id.into(), render));
    }
    fn card_hidden(&self, request_id: &str) {
        self.calls
            .borrow_mut()
            .push(Call::Hidden(request_id.into()));
    }
    fn decide(
        &self,
        request_id: &str,
        render: u64,
        decision: UserDecision,
    ) -> Result<(), DecideError> {
        self.calls
            .borrow_mut()
            .push(Call::Decide(request_id.into(), render, decision));
        if let Some(e) = self.refuse.borrow_mut().take() {
            return Err(e);
        }
        self.send(Event::RequestEnded {
            request_id: request_id.into(),
        });
        Ok(())
    }
    fn check_file(&self, request_id: &str, render: u64) -> Result<(), DecideError> {
        self.calls
            .borrow_mut()
            .push(Call::Check(request_id.into(), render));
        self.refuse.borrow_mut().take().map_or(Ok(()), Err)
    }
    fn file_shown(&self, request_id: &str) {
        self.calls.borrow_mut().push(Call::Shown(request_id.into()));
    }
    fn pause_client(&self, client: &str) {
        self.calls.borrow_mut().push(Call::Pause(client.into()));
    }
}

/// Requests for checking the rendered app by hand (debug builds, `MYXTERM_AGENTS_FAKE=1`): documentation hosts only.
#[cfg(debug_assertions)]
pub(crate) fn demo_events() -> Vec<Event> {
    use myxterm_agent_policy::EnvClass;
    use myxterm_agent_policy::approval::FileBinding;
    use myxterm_agent_service::script_file::ScriptFile;
    use myxterm_agent_service::{
        ApprovalCard, CardFile, CardKey, CardRelease, CheckedFile, Compared, FileCheck,
        connect::SecretUse,
    };
    use std::time::Duration;
    let base = ApprovalCard {
        request_id: "demo-1".into(),
        render: 1,
        client: "opencode".into(),
        grant: "lab-grant".into(),
        profile_id: "demo-lab-web".into(),
        profile_name: "lab-web".into(),
        class: EnvClass::Lab,
        destination: "tester@web1.lab.example:22".into(),
        via: vec!["tester@bastion.lab.example:22".into()],
        proxy: None,
        proxy_command: Vec::new(),
        releases: vec![CardRelease {
            destination: "tester@web1.lab.example:22".into(),
            credential: "lab-admin".into(),
            used_for: SecretUse::SshHop(1),
            other_port: false,
        }],
        legacy: Vec::new(),
        host_keys: vec![
            CardKey {
                hop: "tester@bastion.lab.example:22".into(),
                fingerprint: "SHA256:Zm9yIGRvY3VtZW50YXRpb24gb25seSwgbm90IGEgcmVhbCBrZXk".into(),
            },
            CardKey {
                hop: "tester@web1.lab.example:22".into(),
                fingerprint: "SHA256:YW5vdGhlciBkb2N1bWVudGF0aW9uIGZpbmdlcnByaW50IGhlcmU".into(),
            },
        ],
        grant_expires: Some(jiff::Timestamp::now() + jiff::SignedDuration::from_hours(8)),
        times_approved: 0,
        recent_approvals: 0,
        command: "systemctl status nginx --no-pager".into(),
        reason: Some("Check whether the web server is running before reading its logs.".into()),
        expected: Some("active (running)".into()),
        file: CardFile::NotDetected,
        new_command: true,
        repeat_allowed: true,
        armed_after: Duration::from_millis(600),
    };
    let long: String = (1..=60)
        .map(|i| format!("echo step {i}  && sleep 0\n"))
        .collect::<String>()
        + "rm -rf /tmp/build\u{200B}cache   \u{0430}\u{1b}[0m";
    let second = ApprovalCard {
        request_id: "demo-2".into(),
        render: 1,
        command: long,
        reason: None,
        new_command: false,
        times_approved: 3,
        recent_approvals: 12,
        ..base.clone()
    };
    let stg = ApprovalCard {
        request_id: "demo-3".into(),
        render: 1,
        client: "claude-code".into(),
        profile_id: "demo-stg-db".into(),
        profile_name: "stg-db".into(),
        class: EnvClass::Stg,
        destination: "root@db1.stg.example:2222".into(),
        via: Vec::new(),
        proxy: Some("socks5 proxy.stg.example:1080".into()),
        releases: vec![CardRelease {
            destination: "root@db1.stg.example:2222".into(),
            credential: "stg-root".into(),
            used_for: SecretUse::SshHop(0),
            other_port: true,
        }],
        legacy: vec!["root@db1.stg.example:2222: sha1_kex".into()],
        host_keys: vec![CardKey {
            hop: "root@db1.stg.example:2222".into(),
            fingerprint: "SHA256:ZG9jdW1lbnRhdGlvbiBvbmx5IC0gc3RhZ2luZyBkYXRhYmFzZQ".into(),
        }],
        command: "df -h /var/lib/postgresql".into(),
        ..base.clone()
    };
    let script = "#!/bin/sh\nset -eu\ncd /srv/app\ngit pull --ff-only\nsystemctl restart app\n";
    let now = jiff::Timestamp::now();
    let file = ApprovalCard {
        request_id: "demo-0".into(),
        command: "cd /srv/app && ./deploy.sh".into(),
        file: CardFile::File {
            path: "/srv/app/./deploy.sh".into(),
            state: FileCheck::Checked(Box::new(CheckedFile {
                file: ScriptFile {
                    binding: FileBinding {
                        real_path: "/srv/releases/42/deploy.sh".into(),
                        sha256: [0x5a; 32],
                        size: script.len() as u64,
                    },
                    modified: u32::try_from(now.as_second() - 3600).ok(),
                    bytes: script.as_bytes().into(),
                },
                at: now,
                compared: Compared::First,
            })),
            refused: None,
        },
        ..base.clone()
    };
    vec![
        Event::Approval(Box::new(file)),
        Event::Approval(Box::new(base)),
        Event::Approval(Box::new(second)),
        Event::Approval(Box::new(stg)),
    ]
}
