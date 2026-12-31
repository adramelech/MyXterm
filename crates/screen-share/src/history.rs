//! "Earlier sharing": who knocked, who looked and who had control, and when. For the person, after a bad day (review R1,
//! Q13). Never a picture, a key or a password. A guest who had control can delete it.
//!
//! It is made from what [`Sharing`] shows after each change, so no way in or out is forgotten.

use std::net::IpAddr;

use crate::pipe::Program;
use crate::state::Sharing;

/// The oldest go first.
pub const MOST: usize = 200;
/// Of one guest. After that the last one is made longer.
const TIMES: usize = 20;

/// Seconds since 1970.
pub type Unix = i64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub from: Unix,
    /// `None`: still there, or MyXterm ended before it could write the end down.
    pub until: Option<Unix>,
    pub ip: IpAddr,
    /// The person said yes.
    pub looked: bool,
    /// From and until.
    pub control: Vec<(Unix, Unix)>,
    /// Which program on this computer the connection came from.
    pub program: Option<Program>,
}

impl Visit {
    fn line(&self) -> String {
        let until = self.until.map_or_else(|| "-".into(), |u| u.to_string());
        let control: Vec<String> = (self.control.iter())
            .map(|(a, b)| format!("{a}-{b}"))
            .collect();
        format!(
            "{}\t{until}\t{}\t{}\t{}\t{}",
            self.from,
            self.ip,
            u8::from(self.looked),
            control.join(","),
            self.program.as_ref().map_or("", Program::name)
        )
    }

    fn read(line: &str) -> Option<Visit> {
        let mut parts = line.split('\t');
        let mut next = || parts.next();
        let from = next()?.parse().ok()?;
        let until = match next()? {
            "-" => None,
            u => Some(u.parse().ok()?),
        };
        let ip = next()?.parse().ok()?;
        let looked = next()? == "1";
        let control = (next()?.split(',').filter(|t| !t.is_empty()))
            .map(|t| {
                let (a, b) = t.split_once('-')?;
                Some((a.parse().ok()?, b.parse().ok()?))
            })
            .collect::<Option<Vec<_>>>()?;
        let program = next().and_then(Program::new);
        Some(Visit {
            from,
            until,
            ip,
            looked,
            control: control.into_iter().take(TIMES).collect(),
            program,
        })
    }
}

#[derive(Default)]
pub struct History {
    /// The oldest first.
    visits: Vec<Visit>,
    /// The guests of this run that are here now: their number, and since when they have control.
    here: Vec<(u64, Visit, Option<Unix>)>,
}

impl History {
    /// What a file says. A line that can't be read is left out: another version may have written it.
    pub fn read(text: &str) -> History {
        let mut visits: Vec<Visit> = text.lines().filter_map(Visit::read).collect();
        let more = visits.len().saturating_sub(MOST);
        visits.drain(..more);
        History {
            visits,
            here: Vec::new(),
        }
    }

    /// Those who are here now, too: MyXterm may be ended in the next moment.
    pub fn text(&self) -> String {
        let all = self.visits.iter().map(Visit::line);
        let here = self.here.iter().map(|(_, v, _)| v.line());
        all.chain(here).fold(String::new(), |mut text, l| {
            text.push_str(&l);
            text.push('\n');
            text
        })
    }

    /// The newest first. Not those who are here now.
    pub fn earlier(&self) -> impl Iterator<Item = &Visit> {
        self.visits.iter().rev()
    }

    pub fn is_empty(&self) -> bool {
        self.visits.is_empty()
    }

    /// Those who are here now stay.
    pub fn clear(&mut self) {
        self.visits.clear();
    }

    /// To be called after each change, and once after the end. Whether there is something new to write down.
    pub fn see(&mut self, s: &Sharing, now: Unix) -> bool {
        let mut new = false;
        for (g, looks) in
            (s.knocking().iter().map(|g| (g, false))).chain(s.present().iter().map(|g| (g, true)))
        {
            match self.here.iter_mut().find(|(id, ..)| *id == g.id) {
                Some((_, v, _)) => {
                    new |= looks && !v.looked;
                    v.looked |= looks;
                }
                None => {
                    new = true;
                    let v = Visit {
                        from: now,
                        until: None,
                        ip: g.ip,
                        looked: looks,
                        control: Vec::new(),
                        program: g.program.clone(),
                    };
                    self.here.push((g.id, v, None));
                }
            }
        }
        for (id, v, since) in &mut self.here {
            match (s.in_control() == Some(*id), &since) {
                (true, None) => {
                    *since = Some(now);
                    // At once: a guest with control may end MyXterm.
                    if v.control.len() < TIMES {
                        v.control.push((now, now));
                    }
                    new = true;
                }
                (false, Some(_)) => {
                    *since = None;
                    if let Some(last) = v.control.last_mut() {
                        last.1 = now;
                    }
                    new = true;
                }
                _ => {}
            }
        }
        let is_here = |id: u64| s.knocking().iter().chain(s.present()).any(|g| g.id == id);
        let (stay, gone): (Vec<_>, Vec<_>) =
            (self.here.drain(..)).partition(|(id, ..)| is_here(*id));
        self.here = stay;
        for (_, mut v, _) in gone {
            v.until = Some(now);
            self.visits.push(v);
            new = true;
        }
        let more = self.visits.len().saturating_sub(MOST);
        self.visits.drain(..more);
        new
    }
}
