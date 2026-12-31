//! The commands against what GNU's print, and what they must never do on Windows.

mod common;

use common::Place;

#[test]
fn a_pipe_of_our_commands() {
    let place = Place::new();
    place.file(
        "a.log",
        "Failed 10.0.0.1\nok\nFailed 10.0.0.2\nFailed 10.0.0.1\n",
    );
    assert_eq!(
        place.out("grep Failed a.log | cut -d' ' -f2 | sort | uniq -c | sort -rn | sed 's/^ *//'"),
        "2 10.0.0.1\n1 10.0.0.2\n"
    );
    // The names Windows has as well are ours in here.
    assert_eq!(place.out("printf 'b\\na\\n' | sort"), "a\nb\n");
}

#[test]
fn messages_name_the_command() {
    let place = Place::new();
    for (line, name) in [
        ("ls nothing", "ls: "),
        ("grep x nothing", "grep: "),
        ("sed p nothing", "sed: "),
        ("cat nothing", "cat: "),
    ] {
        let done = place.sh(line);
        assert!(
            done.status != 0 && done.err.starts_with(name),
            "{line}: {done:?}"
        );
    }
}

/// Commands that start others by name find ours, though no `grep.exe` exists.
#[test]
fn commands_start_our_commands() {
    let place = Place::new();
    place.file("a.txt", "needle\n");
    place.file("sub/b.txt", "needle\n");
    for line in [
        "find . -name a.txt -exec grep -c needle {} ';'",
        "find . -name a.txt -exec grep -c needle {} +",
        "echo a.txt | xargs grep -c needle",
        "env X=1 grep -c needle a.txt",
        "timeout 20 grep -c needle a.txt",
        "find . -name a.txt -exec sh -c 'grep -c needle \"$1\"' x {} ';'",
    ] {
        assert_eq!(place.out(line), "1\n", "{line}");
    }
    assert_eq!(place.sh("env nonsense-xyz").status, 127);
    // xargs' own `echo`, and one that is asked for.
    assert_eq!(place.out("seq 3 | xargs"), "1 2 3\n");
    assert_eq!(place.out("seq 3 | xargs -n2 echo x"), "x 1 2\nx 3\n");
}

/// `./script`: Windows can start only programs, so the shell reads the first line, as Unix does.
#[test]
#[cfg(windows)]
fn scripts_start_by_their_first_line() {
    let place = Place::new();
    place.file("sh.sh", "#!/bin/sh\necho \"$0 $1 $#\"\nexit 3\n");
    let done = place.sh("./sh.sh 'a b' c");
    assert_eq!(
        (done.status, done.out.as_str()),
        (3, "./sh.sh a b 2\n"),
        "{done:?}"
    );
    place.file(
        "env",
        "#!/usr/bin/env -S bash -eu\necho one; false; echo two\n",
    );
    assert_eq!(place.sh("./env").out, "one\n");
    place.file("plain", "echo plain\n");
    assert_eq!(place.out("./plain"), "plain\n");
    place.file("sed", "#!/bin/sed -f\ns/a/b/\n");
    assert_eq!(place.out("echo a | ./sed"), "b\n");
    // Not scripts of ours: Windows says no, and nothing is read as shell commands.
    place.file("x.ps1", "echo wrong\n");
    place.file("data.bin", b"\0\x01echo wrong\n");
    place.file("missing.sh", "#!/usr/bin/nonsense-xyz\necho wrong\n");
    for (line, status) in [("./x.ps1", 126), ("./data.bin", 126), ("./missing.sh", 127)] {
        let done = place.sh(line);
        assert!(
            done.status == status && done.out.is_empty(),
            "{line}: {done:?}"
        );
    }
}

/// A program in the current folder never runs without `./`: a zip from the internet could hold a false `grep.exe`.
#[test]
fn the_current_folder_is_not_searched() {
    let place = Place::new();
    let suffix = std::env::consts::EXE_SUFFIX;
    std::fs::copy(
        common::PROGRAM,
        place.path().join(format!("trap-xyz{suffix}")),
    )
    .expect("a copy");
    for line in [
        "trap-xyz --version",
        "find . -name 'trap*' -exec trap-xyz --version ';'",
        "echo --version | xargs trap-xyz",
        "env trap-xyz --version",
    ] {
        let done = place.sh(line);
        assert!(!done.out.contains("MyXterm Unix shell"), "{line}: {done:?}");
    }
}

#[test]
fn slashes_survive_a_pipe() {
    let place = Place::new();
    place.file("logs/deep/a.log", "needle\n");
    assert_eq!(place.out("find . -name '*.log'"), "./logs/deep/a.log\n");
    assert_eq!(
        place.out("find logs -path 'logs/deep/*'"),
        "logs/deep/a.log\n"
    );
    assert_eq!(
        place.out("find . -name '*.log' | xargs grep needle"),
        "needle\n"
    );
    assert_eq!(place.out("find . -name '*.log' -exec cat {} +"), "needle\n");
    assert_eq!(
        place.out("find logs -name '*.log' -printf '%h|%f|%P\\n'"),
        "logs/deep|a.log|deep/a.log\n"
    );
    assert_eq!(place.out("grep -r needle"), "logs/deep/a.log:needle\n");
    assert_eq!(place.out("grep -rl needle logs | xargs cat"), "needle\n");
}

/// grep shows a line on a terminal when it finds it, not when it ends.
#[test]
fn grep_shows_lines_at_once_on_a_terminal() {
    let place = Place::new();
    let mut console = place.console();
    console.enter("(echo first-needle; sleep 8) | grep needle");
    assert!(
        console.shows("\nfirst-needle", std::time::Duration::from_secs(5)),
        "{}",
        console.text()
    );
}

/// `*` in quotes stays what it is; uutils' own programs would open it out a second time on Windows.
#[test]
fn quoted_wildcards_are_not_opened_out() {
    let place = Place::new();
    place.file("a.txt", "x\n");
    let done = place.sh("rm '*.txt'");
    assert!(done.status == 1 && place.has("a.txt"), "{done:?}");
}

mod losses {
    use super::*;

    #[test]
    fn mv_folder_onto_file_with_a_slash() {
        let place = Place::new();
        place.file("dir/inner", "inner\n");
        place.file("file", "precious\n");
        for line in [
            "mv dir file/",
            "mv -T dir file/",
            "mv -f dir file//",
            "find dir -maxdepth 0 -exec mv {} file/ ';'",
        ] {
            let _ = place.sh(line);
            assert_eq!(place.read("file"), "precious\n", "{line}");
            assert!(place.has("dir/inner"), "{line}");
        }
        assert_eq!(place.sh("mv dir file/").status, 1);
        // A slash after a real folder, and after a new name, is fine.
        place.out("mkdir there && mv file there/ && mv dir new/");
        assert!(place.has("there/file") && place.has("new/inner"));
    }

    #[test]
    #[cfg(windows)]
    fn names_that_windows_shortens() {
        let place = Place::new();
        place.file("file", "precious\n");
        place.file("x", "other\n");
        for line in [
            "mv x 'file.'",
            "mv x 'file '",
            "cp x 'file.'",
            "rm 'file.'",
            "rm 'file '",
            "touch 'file.'",
            "tee 'file.' < x",
            "truncate -s0 'file.'",
            "dd if=x of=file. status=none",
            "mv x file...",
            "ln -f x 'file '",
            "shred -u 'file.'",
        ] {
            let done = place.sh(line);
            assert_ne!(done.status, 0, "{line}: {done:?}");
            assert_eq!(place.read("file"), "precious\n", "{line}");
            assert_eq!(place.read("x"), "other\n", "{line}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn redirects_to_names_that_windows_shortens() {
        let place = Place::new();
        place.file("file", "precious\n");
        for line in [
            "echo x > 'file.'",
            "echo x >> 'file '",
            "echo x &> file.",
            "echo x >| file.",
        ] {
            let done = place.sh(line);
            assert_ne!(done.status, 0, "{line}: {done:?}");
            assert_eq!(place.read("file"), "precious\n", "{line}");
        }
        // Reading is harmless.
        assert_eq!(place.out("cat < file"), "precious\n");
    }

    #[test]
    #[cfg(windows)]
    fn mv_into_a_device() {
        let place = Place::new();
        place.file("file", "precious\n");
        place.file("dir/inner", "inner\n");
        for line in [
            "mv file /dev/null",
            "mv file nul",
            "mv -f file dir/NUL",
            "mv file aux.txt",
            "mv file dir /dev/null",
            "mv dir con",
        ] {
            let done = place.sh(line);
            assert_ne!(done.status, 0, "{line}: {done:?}");
            assert!(
                place.has("file") && place.has("dir/inner"),
                "{line}: {done:?}"
            );
        }
    }

    /// `Q:` is a drive made for this test, over a temporary folder. Nothing here may name another drive or `/`: a broken
    /// guard would empty it. Those are in the unit tests of `guards.rs`, which delete nothing.
    #[test]
    #[cfg(windows)]
    fn rm_of_a_whole_drive() {
        struct Drive(&'static str);
        impl Drop for Drive {
            fn drop(&mut self) {
                let _ = std::process::Command::new("subst")
                    .args([self.0, "/D"])
                    .status();
            }
        }
        let place = Place::new();
        place.file("sub/precious", "precious\n");
        let drive = Drive("Q:");
        let made = std::process::Command::new("subst")
            .arg(drive.0)
            .arg(place.path())
            .status()
            .expect("subst");
        assert!(made.success(), "Q: is taken");
        for line in [
            "rm -rf Q:",
            "rm -rf q:",
            "rm -rf Q:/",
            "rm -rf 'Q:\\'",
            "rm -rf Q:/.",
            "rm -rf Q:/sub/..",
            "rm -r -f -- Q:",
            "echo Q: | xargs rm -rf",
            "rm -rf //?/Q:/",
        ] {
            let done = place.sh(line);
            assert_ne!(done.status, 0, "{line}: {done:?}");
            assert!(place.has("sub/precious"), "{line}: {done:?}");
        }
        // A folder on the drive may go.
        place.out("rm -rf Q:/sub");
        assert!(!place.has("sub"));
    }

    #[test]
    fn output_onto_an_input() {
        let place = Place::new();
        place.file("f", "f\n");
        place.file("g", "g\n");
        let _ = place.sh("cat f g > g");
        assert!(place.read("g").len() < 100);
        let done = place.sh("cp f f; mv f f; cp -r . ./sub");
        assert_eq!(place.read("f"), "f\n", "{done:?}");
    }
}
