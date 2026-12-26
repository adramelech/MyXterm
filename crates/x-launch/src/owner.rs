//! Container profiles and who owns them. Every server has a profile of its own with a random name. A file in MyXterm's
//! data folder, held open as long as the server lives, says which profile is whose, so that what a killed MyXterm leaves
//! can be removed later without ever touching a foreign one.

/// Every profile name begins with it, 32 hex digits follow.
pub const PREFIX: &str = "MyXterm.X11.";
/// Largest owner file read back.
pub const FILE_MAX: usize = 2048;

/// A new profile's name, the mark on the profile itself (its display name) and the owner file's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub name: String,
    pub tag: String,
    /// Account and computer: a portable copy's data folder travels.
    pub who: String,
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
        }
    }

    pub fn file_name(&self) -> String {
        format!("{}.lock", self.name)
    }

    pub fn text(&self) -> String {
        format!("{}\n{}\n{}\n", self.name, self.tag, self.who)
    }

    /// The owner a file names, if it is one of ours: its own name inside, three whole lines and nothing more.
    pub fn read(file_name: &str, text: &str) -> Option<Owner> {
        let name = profile_of(file_name)?;
        let lines: Vec<&str> = text.strip_suffix('\n')?.split('\n').collect();
        let [n, tag, who] = lines[..] else {
            return None;
        };
        (n == name && !tag.is_empty() && !who.is_empty()).then(|| Owner {
            name: n.into(),
            tag: tag.into(),
            who: who.into(),
        })
    }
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
    }
}
