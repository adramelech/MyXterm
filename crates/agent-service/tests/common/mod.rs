//! Shared by the endpoint tests (Unix socket and Windows pipe): one LAB profile granted to one paired client.
#![allow(dead_code)]

use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::audit::{AuditLog, AuditWriter, Retention};
use myxterm_agent_policy::grants::{
    AgentPin, Capability, Grant, Grants, HopPin, LabelPin, LegacyPin, MethodsPin, ProfilePin, Scope,
};
use myxterm_agent_service::connect::NoSecrets;
use myxterm_agent_service::{Config, Event, LiveProfile, Profiles, Service};
use serde_json::Value;
use std::io::Write;
use std::sync::{Arc, Mutex};

pub fn pin() -> ProfilePin {
    ProfilePin {
        profile_id: "p1".into(),
        name: "lab-web".into(),
        class: "LAB".into(),
        label: LabelPin {
            tag: Some("lab".into()),
            production_like: false,
            lab_class: true,
        },
        engine: "builtin".into(),
        target: HopPin {
            host: "192.0.2.10".into(),
            port: 22,
            user: "ops".into(),
            credential: None,
            identity_files: vec![],
            certificate_files: vec![],
            default_identities: false,
            identity_fingerprints: vec![],
            methods: MethodsPin {
                agent: true,
                ..MethodsPin::default()
            },
            legacy: LegacyPin::default(),
            host_key:
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"
                    .into(),
            password_to_port: false,
        },
        jumps: vec![],
        proxy: None,
        proxy_command: vec![],
        agent: AgentPin::Disabled,
        notes: String::new(),
    }
}

pub struct One;
impl Profiles for One {
    fn live(&self, id: &str) -> Option<LiveProfile> {
        let mut p = pin();
        p.target.host_key.clear();
        (id == "p1").then_some(LiveProfile {
            pin: p,
            class: EnvClass::Lab,
            folder: vec!["lab".into()],
        })
    }
}

#[derive(Clone, Default)]
pub struct Out(pub Arc<Mutex<Vec<u8>>>);
impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn meta(v: &Value) -> Value {
    serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

pub fn grant() -> Grant {
    let now = jiff::Timestamp::now();
    Grant {
        id: "g1".into(),
        client: "opencode-7f3a".into(),
        created: now.to_string(),
        expires: (now + jiff::SignedDuration::from_hours(1)).to_string(),
        scope: Scope::Profile,
        capabilities: vec![Capability::Exec],
        show_addresses: false,
        max_output_bytes: None,
        timeout_s: None,
        profiles: vec![pin()],
    }
}

pub fn service(dir: &std::path::Path, events: Arc<Mutex<Vec<Event>>>) -> Arc<Service> {
    service_with(dir, events, Arc::new(One))
}

pub fn service_with(
    dir: &std::path::Path,
    events: Arc<Mutex<Vec<Event>>>,
    profiles: Arc<dyn Profiles>,
) -> Arc<Service> {
    let service = Arc::new(Service::new(
        Config {
            known_hosts: vec![],
        },
        Grants::new(vec![grant()]).unwrap(),
        profiles,
        Arc::new(NoSecrets),
        AuditWriter::spawn(AuditLog::open(&dir.join("agents"), Retention::default()).unwrap())
            .unwrap(),
        move |e| events.lock().unwrap().push(e),
        tokio::runtime::Handle::current(),
    ));
    service
        .allow_this_run(&service.review().digest)
        .expect("review unchanged");
    service.pair_client("opencode-7f3a");
    service
}
