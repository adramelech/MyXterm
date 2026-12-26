//! "Tailscale devices…" (SESS-110): the devices of the tailnet this computer is in, as its own `tailscale` command
//! lists them (`tailscale status --json`, [`myxterm_tailnet`]). One is opened over SSH or saved as a session. MyXterm
//! talks to no Tailscale service and changes nothing in the tailnet; nothing connects before it is picked.

use super::list_sheet::{Cell, Kept, Known, Line, ListSheet, Press, Source, beside};
use super::*;
use myxterm_tailnet::{Answer, Device, Why};
use std::time::Duration;

const ANSWER: Duration = Duration::from_secs(10);

pub(super) struct Tailnet {
    tailnet: String,
    list: Vec<Device>,
    /// What is saved for each of `list`.
    kept: Vec<Kept>,
    more: bool,
    trouble: Option<String>,
    asking: bool,
    known: Known,
    /// Tests: this computer's Tailscale isn't asked.
    #[cfg(test)]
    fixed: bool,
}

type View = ListSheet<Tailnet>;

/// Blocks.
fn ask() -> Result<(String, Vec<Device>, bool), String> {
    let tool = myxterm_local_tool::tailscale().ok_or(tr!(
        "Tailscale's command isn't on this computer, or not where its makers install it."
    ))?;
    let args = myxterm_tailnet::ARGS.map(String::from);
    let ran = myxterm_local_tool::ask(&tool, &args, None, myxterm_tailnet::MAX_ANSWER, ANSWER)
        .map_err(|e| match e {
            myxterm_local_tool::Failed::TimedOut => tr!("Tailscale didn't answer.").to_owned(),
            myxterm_local_tool::Failed::NotStarted(e) => {
                tr!("Tailscale's command couldn't be started: {e}", e = e)
            }
        })?;
    if ran.cut {
        return Err(tr!("This tailnet has more devices than MyXterm can list.").into());
    }
    // It fails when Tailscale isn't connected and says so in the same answer.
    match myxterm_tailnet::parse(&ran.out) {
        Answer::Devices {
            tailnet,
            list,
            more,
        } => Ok((tailnet, list, more)),
        Answer::NotConnected(why) => Err(match why {
            Why::Stopped => tr!("Tailscale is off on this computer. Turn it on, then refresh."),
            Why::SignedOut => tr!("Tailscale isn't signed in on this computer."),
            Why::NotApproved => {
                tr!("This computer waits for the approval of your tailnet's administrator.")
            }
            Why::Starting => tr!("Tailscale is starting. Refresh in a moment."),
        }
        .into()),
        Answer::NotUnderstood => {
            Err(tr!("Tailscale's answer can't be read. Is Tailscale running?").into())
        }
    }
}

impl Tailnet {
    fn take(&mut self, tailnet: String, list: Vec<Device>, more: bool) {
        // Once, not at every key in the search field.
        self.kept = (list.iter())
            .map(|d| self.known.of(d.hosts.iter().map(String::as_str)))
            .collect();
        (self.tailnet, self.list, self.more) = (tailnet, list, more);
    }

    /// Whose a device is, or its tags.
    fn who(d: &Device) -> String {
        match (d.shared, d.tags.is_empty()) {
            (true, _) => {
                let shared = tr!("shared by another person");
                match d.owner.is_empty() {
                    true => shared.into(),
                    false => format!("{shared}: {}", d.owner),
                }
            }
            (false, true) => d.owner.clone(),
            (false, false) => d.tags.join(", "),
        }
    }
}

impl Source for Tailnet {
    type Act = std::convert::Infallible;
    const ID: &'static str = "tailnet"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        tr!("Tailscale devices")
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        #[cfg(test)]
        if v.s.fixed {
            return;
        }
        if v.s.asking {
            return;
        }
        v.s.asking = true;
        v.s.trouble = None;
        let asked = async { beside(ask).await };
        v.ask(
            asked,
            |v, r, _| {
                v.s.asking = false;
                let lost =
                    || Err(tr!("Tailscale's answer can't be read. Is Tailscale running?").into());
                match r.unwrap_or_else(lost) {
                    Ok((tailnet, list, more)) => v.s.take(tailnet, list, more),
                    Err(e) => {
                        (v.s.list, v.s.kept) = Default::default();
                        v.s.trouble = Some(e);
                    }
                }
            },
            cx,
        );
    }

    fn lines(&self, _: &str) -> Vec<Line> {
        (self.list.iter().zip(&self.kept))
            .map(|(d, saved)| {
                let state = match (d.this, d.expired, d.online) {
                    (true, ..) => tr!("this computer"),
                    (_, true, _) => tr!(ctx = "a device of a tailnet", "expired"),
                    (_, _, true) => tr!(ctx = "a device of a tailnet", "online"),
                    (_, _, false) => tr!(ctx = "a device of a tailnet", "offline"),
                };
                let who = Self::who(d);
                let kept = (saved.name.as_ref()).map_or(String::new(), |name| {
                    tr!("saved as \u{201c}{name}\u{201d}", name = name)
                });
                // Another person's device says so in the row itself.
                let last = match kept.is_empty() || d.shared {
                    true => &who,
                    false => &kept,
                };
                let col = match d.online {
                    true => color::OK,
                    false => color::TEXT_TERTIARY,
                };
                Line {
                    key: d.ip.to_string(),
                    dot: Some((col, d.online)),
                    env: saved.environment.clone(),
                    cells: vec![
                        Cell::name(0.28, d.name.clone()),
                        // What a session gets.
                        Cell::name(0.28, d.address.clone()),
                        Cell::new(0.09, d.os.clone()),
                        Cell::new(0.14, state),
                        Cell::new(0.21, last.clone()),
                    ],
                    whole: {
                        let ip = d.ip.to_string();
                        let ip = if ip == d.address { "" } else { &ip };
                        [&d.name, &d.address, ip, &d.os, state, &who, &kept]
                            .into_iter()
                            .filter(|t| !t.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n")
                    },
                }
            })
            .collect()
    }

    fn whose(&self, _: &App) -> (Option<String>, String) {
        let from = tr!("as this computer sees it").to_owned();
        let text = match self.tailnet.is_empty() {
            true => from,
            false => format!("{} \u{b7} {from}", self.tailnet),
        };
        (None, text)
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::{Primary, Secondary};
        let Some(d) = self.list.get(i).filter(|d| !d.this) else {
            return Vec::new();
        };
        let mut v = Vec::new();
        if self.kept.get(i).is_some_and(|k| k.ssh.is_some()) {
            v.push(Press::new(
                "tailnet-saved",
                tr!("Open the session"),
                Primary,
            ));
        } else if d.is_windows() {
            // Mostly Remote Desktop: its details are filled in first.
            v.push(Press::new(
                "tailnet-ssh",
                tr!("Connect with SSH"),
                Secondary,
            ));
        } else if !d.is_mobile() {
            v.push(Press::new("tailnet-ssh", tr!("Connect with SSH"), Primary));
        }
        v.push(Press::new(
            "tailnet-save",
            tr!("Save as a session\u{2026}"),
            Secondary,
        ));
        v
    }

    fn of_all(&self) -> Vec<Press> {
        vec![Press::new(
            "tailnet-refresh",
            tr!(ctx = "containers of a host", "Refresh"),
            ButtonKind::Ghost,
        )]
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        _: &mut Window,
        cx: &mut Context<View>,
    ) {
        if id == "tailnet-refresh" {
            return Tailnet::refresh(v, cx);
        }
        let Some(d) = row.and_then(|i| v.s.list.get(i)).cloned() else {
            return;
        };
        match id {
            "tailnet-saved" => {
                let Some(saved) = row.and_then(|i| v.s.kept.get(i)?.ssh.clone()) else {
                    return;
                };
                v.close_and(
                    move |ws, window, cx| {
                        if let Some(e) = ws.entry_by_id(&saved).cloned() {
                            ws.open_entry(&e, false, window, cx);
                        }
                    },
                    cx,
                );
            }
            "tailnet-ssh" => {
                let target = connect::SshTarget {
                    host: d.address.clone(),
                    ..Default::default()
                };
                v.close_and(
                    move |ws, window, cx| ws.open_quick(target, false, window, cx),
                    cx,
                );
            }
            "tailnet-save" => {
                let mut e = myxterm_sessions::entry(&d.name, &d.address, None, None);
                if d.is_windows() {
                    e.kind = Kind::Rdp;
                }
                v.close_and(move |ws, window, cx| ws.open_prefilled(e, window, cx), cx);
            }
            _ => {}
        }
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if self.asking {
            v.push((false, tr!("Asking Tailscale\u{2026}").into()));
        }
        if let Some(t) = &self.trouble {
            v.push((true, t.clone()));
        }
        if self.more {
            v.push((false, tr!("There are more than this list shows.").into()));
        }
        v
    }

    fn back(_: &mut View, _: &mut Window, _: &mut Context<View>) -> bool {
        false
    }

    fn prod(&self, act: &Self::Act, _: &App) -> bool {
        match *act {}
    }

    fn go(_: &mut View, act: Self::Act, _: &mut Context<View>) {
        match act {}
    }
}

impl Workspace {
    pub(super) fn open_tailnet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = Tailnet {
            tailnet: String::new(),
            list: Vec::new(),
            kept: Vec::new(),
            more: false,
            trouble: None,
            asking: false,
            known: self.known(),
            #[cfg(test)]
            fixed: false,
        };
        self.open_list(s, window, cx);
    }
}

#[cfg(test)]
#[path = "tailnet_view_tests.rs"]
mod tests;
