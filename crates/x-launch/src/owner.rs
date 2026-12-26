//! Container profiles and who owns them. Every server has a profile of its own with a random name. A file in MyXterm's
//! data folder, held open as long as the server lives, says which profile is whose, so that what a killed MyXterm leaves
//! can be removed later without ever touching a foreign one.

/// Every profile name begins with it, 32 hex digits follow.
pub const PREFIX: &str = "MyXterm.X11.";
/// Largest owner file read back.
pub const FILE_MAX: usize = 2048;

/// A new profile's name, the mark on the profile itself (its display name) and the owner file's content.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Owner {
    pub name: String,
    pub tag: String,
    /// Account and computer: a portable copy's data folder travels.
    pub who: String,
    /// The container's SID as Windows named it when it was made. `None`: killed before that was written.
    pub sid: Option<String>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Owner {
    /// `random`: 24 fresh bytes.
    pub fn new(random: &[u8; 24], who: String) -> Owner {
        Owner {
            name: format!("{PREFIX}{}", hex(&random[..16])),
            tag: format!("MyXterm X server {}", hex(&random[16..])),
            who,
            sid: None,
        }
    }

    pub fn file_name(&self) -> String {
        format!("{}.lock", self.name)
    }

    pub fn text(&self) -> String {
        let sid = self.sid.as_ref().map(|s| format!("{s}\n"));
        format!(
            "{}\n{}\n{}\n{}",
            self.name,
            self.tag,
            self.who,
            sid.unwrap_or_default()
        )
    }

    /// The owner a file names, if it is one of ours: its own name inside, three whole lines or four with the container's
    /// SID, and nothing more.
    pub fn read(file_name: &str, text: &str) -> Option<Owner> {
        let name = profile_of(file_name)?;
        let lines: Vec<&str> = text.strip_suffix('\n')?.split('\n').collect();
        let (n, tag, who, sid) = match lines[..] {
            [n, tag, who] => (n, tag, who, None),
            [n, tag, who, sid] if is_container(sid) => (n, tag, who, Some(sid.into())),
            _ => return None,
        };
        (n == name && !tag.is_empty() && !who.is_empty()).then(|| Owner {
            name: n.into(),
            tag: tag.into(),
            who: who.into(),
            sid,
        })
    }
}

/// A container's SID and nothing that could lead elsewhere as the name of a registry key.
fn is_container(sid: &str) -> bool {
    sid.strip_prefix("S-1-15-2-").is_some_and(|n| {
        n.split('-')
            .all(|n| (1..=10).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// The profile an owner file's name stands for.
pub fn profile_of(file_name: &str) -> Option<&str> {
    let name = file_name.strip_suffix(".lock")?;
    let id = name.strip_prefix(PREFIX)?;
    (id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_our_own_files_are_read_as_ours() {
        let o = Owner::new(&[0xab; 24], "S-1-5-21-1@PC".into());
        assert_eq!(o.name.len(), PREFIX.len() + 32);
        let f = o.file_name();
        assert_eq!(Owner::read(&f, &o.text()), Some(o.clone()));
        assert_eq!(profile_of(&f), Some(o.name.as_str()));
        for bad in [
            "x.lock",
            "MyXterm.X11.ab.lock",
            "MyXterm.X11..lock",
            &f[..f.len() - 5],
        ] {
            assert_eq!(profile_of(bad), None, "{bad}");
        }
        assert_eq!(profile_of(&f.replace("ab", "AB")), None);
        let other = Owner::new(&[1; 24], o.who.clone());
        assert_eq!(
            Owner::read(&f, &other.text()),
            None,
            "names another profile"
        );
        for cut in [0, 10, o.text().len() - 1] {
            assert_eq!(Owner::read(&f, &o.text()[..cut]), None, "cut at {cut}");
        }
        assert_eq!(Owner::read(&f, &format!("{}more\n", o.text())), None);
        let made = Owner {
            sid: Some("S-1-15-2-34-13-31-70-31-36-84-17-341-167-22".into()),
            ..o.clone()
        };
        assert!(made.text().starts_with(&o.text()), "the SID is added last");
        assert_eq!(Owner::read(&f, &made.text()), Some(made.clone()));
        assert_eq!(Owner::read(&f, &format!("{}more\n", made.text())), None);
        for bad in [
            "S-1-5-21-1",
            "S-1-15-2-",
            "S-1-15-2-1\\..\\x",
            "S-1-15-2-1-",
        ] {
            let text = format!("{}{bad}\n", o.text());
            assert_eq!(Owner::read(&f, &text), None, "{bad}");
        }
    }
}
