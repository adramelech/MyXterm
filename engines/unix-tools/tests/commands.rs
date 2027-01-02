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

/// The same with a PATH that has entries which aren't full paths, as many Windows PCs have: `;;`, `.`, `bin`.
#[test]
#[cfg(windows)]
fn only_full_paths_are_searched() {
    let place = Place::new();
    for folder in ["", "bin/"] {
        std::fs::create_dir_all(place.path().join("bin")).expect("a folder");
        std::fs::copy(
            common::PROGRAM,
            place.path().join(format!("{folder}trap-xyz.exe")),
        )
        .expect("a copy");
        place.file(&format!("{folder}trap-abc"), "echo MyXterm Unix shell\n");
        place.file(
            &format!("{folder}trap-bat.bat"),
            "@echo MyXterm Unix shell\r\n",
        );
    }
    let before = std::env::var("PATH").expect("a PATH");
    let mut lines: Vec<String> = Vec::new();
    for name in ["trap-xyz", "trap-abc", "trap-bat"] {
        lines.extend([
            format!("{name} --version"),
            format!("env {name} --version"),
            format!("echo --version | xargs {name}"),
            format!("find . -maxdepth 0 -exec {name} --version ';'"),
            format!("timeout 5 {name} --version"),
            format!("command -v {name} && echo MyXterm Unix shell"),
            format!("which {name} && echo MyXterm Unix shell"),
        ]);
    }
    for wrong in [".;", ";", ";;", "bin;", ".\\bin;", "./bin;"] {
        let path = format!("{wrong}{before};.;;bin");
        for line in &lines {
            // The PATH that the shell is born with, and one that is set in it.
            for done in [
                place.sh_with(line, &[("PATH", &path)]),
                place.sh_with(&format!("export PATH=\"$P\"; {line}"), &[("P", &path)]),
            ] {
                assert!(
                    !done.out.contains("MyXterm Unix shell"),
                    "{wrong} {line}: {done:?}"
                );
            }
        }
    }
    // With a path it runs, and a full one in PATH is searched.
    assert!(
        place
            .out("./trap-xyz --version")
            .contains("MyXterm Unix shell")
    );
    let full = format!(".;{}", place.path().join("bin").display());
    let done = place.sh_with("trap-xyz --version", &[("PATH", &full)]);
    assert!(done.out.contains("MyXterm Unix shell"), "{done:?}");
}

/// `./name` is the file of that name, although Windows would take `name.bat`.
#[test]
#[cfg(windows)]
fn a_script_beside_its_batch_file() {
    let place = Place::new();
    place.file("gradlew", "#!/bin/sh\necho script\n");
    place.file("gradlew.bat", "@echo batch\r\n");
    assert_eq!(place.out("./gradlew"), "script\n");
    assert_eq!(place.out("./gradlew.bat"), "batch\r\n");
    // From another folder than the one the shell was started in.
    place.file("sub/x", "");
    assert_eq!(place.out("cd sub; ../gradlew"), "script\n");
    assert_eq!(place.out("cd sub; ../gradlew.bat"), "batch\r\n");
    std::fs::copy(common::PROGRAM, place.path().join("sub/own.exe")).expect("a copy");
    for line in [
        "cd sub; ./own.exe -c 'echo own'",
        "cd sub; ./own -c 'echo own'",
        "sub/own -c 'echo own'",
    ] {
        assert_eq!(place.out(line), "own\n", "{line}");
    }
    std::fs::remove_file(place.path().join("gradlew")).expect("deleted");
    assert_eq!(place.out("./gradlew"), "batch\r\n");
}

/// `timeout` ends what its command has started, too, and nothing when the command ends by itself.
#[test]
#[cfg(windows)]
fn timeout_ends_all_of_it() {
    let place = Place::new();
    let start = std::time::Instant::now();
    let done = place.sh("timeout 1 sh -c 'sleep 20; echo no' | cat");
    assert!(
        start.elapsed().as_secs() < 10 && done.out.is_empty(),
        "{done:?}"
    );
    place.file("late", "sleep 2\necho later > $1\n");
    place.out("timeout 5 sh -c 'sh late after &'");
    assert_eq!(
        place.sh("timeout 1 sh -c 'sh late never & sleep 9'").status,
        124
    );
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(place.has("after") && !place.has("never"));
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
            "sort -o 'file.' x",
            "sort -o'file ' x",
            "shuf -o file. x",
            "uniq x file.",
            "sed -i s/precious/new/ 'file.'",
            "sed -n 'w file.' x",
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
            "echo x > './a/../file.'",
        ] {
            let done = place.sh(line);
            assert_ne!(done.status, 0, "{line}: {done:?}");
            assert_eq!(place.read("file"), "precious\n", "{line}");
        }
        place.file("dir/file", "precious\n");
        assert_ne!(place.sh("echo x > 'dir./file'").status, 0);
        assert_eq!(place.read("dir/file"), "precious\n");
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
            "rm -rf Q:.",
            "rm -rf Q:..",
            "rm -rf Q:./",
            "rm -rf 'Q:..\\'",
            "rm -r Q:sub/..",
            "find Q:/sub -maxdepth 0 -exec rm -rf Q:. ';'",
        ] {
            // From a folder of that drive: `Q:.` is the current one there.
            let done = place.sh(&format!("cd Q:/sub && {line}"));
            // `find` has its own status.
            assert!(
                done.status != 0 || line.starts_with("find"),
                "{line}: {done:?}"
            );
            assert!(done.err.contains("rm: "), "{line}: {done:?}");
            assert!(place.has("sub/precious"), "{line}: {done:?}");
        }
        // A folder on the drive may go.
        place.out("rm -rf Q:/sub");
        assert!(!place.has("sub"));
    }

    /// Whatever happens to the file while `sed -i` runs, one of the two texts is left under its name, and the new one under
    /// the name in the message.
    #[test]
    #[cfg(windows)]
    fn sed_in_place_never_loses_both_texts() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let place = Place::new();
        let path = place.file("f", "old\n");
        // Read, write and delete are what another program may allow; 1 | 2 is what most allow, 7 what scanners allow.
        for share in [1, 3, 7] {
            place.file("f", "old\n");
            let held = std::fs::File::options()
                .read(true)
                .share_mode(share)
                .open(&path)
                .expect("open");
            for line in ["sed -i s/old/new/ f", "sed -i.bak s/old/new/ f"] {
                let done = place.sh(line);
                let kept = std::fs::read_to_string(&path).expect("the file is there");
                if done.status == 0 {
                    assert_eq!(kept, "new\n", "{share} {line}: {done:?}");
                    break;
                }
                assert_eq!(kept, "old\n", "{share} {line}: {done:?}");
                let name = done.err.rsplit('\'').nth(1).expect("a name").to_owned();
                assert_eq!(place.read(&name), "new\n", "{share} {line}: {done:?}");
                std::fs::remove_file(place.path().join(name)).expect("deleted");
            }
            drop(held);
            assert!(place.has("f"), "{share}");
        }
        let left = std::fs::read_dir(place.path())
            .expect("the folder")
            .flatten();
        let left: Vec<_> = left
            .map(|it| it.file_name())
            .filter(|name| name != "f" && name != "f.bak")
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// Who may read a file, and what else is stored with it.
    #[test]
    #[cfg(windows)]
    fn sed_in_place_keeps_rights_and_streams() {
        let place = Place::new();
        let path = place.file("f", "old\n");
        // `join` would take `f:` for a drive.
        let stream = format!("{}:extra", path.display());
        std::fs::write(&stream, "extra").expect("a data stream");
        let icacls = |args: &[&str]| {
            let done = std::process::Command::new("icacls")
                .arg(&path)
                .args(args)
                .output()
                .expect("icacls");
            String::from_utf8_lossy(&done.stdout).into_owned()
        };
        // Nobody by inheritance, all to the group of the users.
        icacls(&[
            "/inheritance:r",
            "/grant",
            "*S-1-5-32-545:(F)",
            "/grant",
            "*S-1-5-32-544:(F)",
        ]);
        let before = icacls(&[]);
        assert!(!before.contains("(I)"), "{before}");
        for line in ["sed -i s/old/new/ f", "sed -i.bak s/new/newer/ f"] {
            place.out(line);
            assert_eq!(icacls(&[]), before, "{line}");
            let kept = std::fs::read_to_string(&stream).expect("the stream");
            assert_eq!(kept, "extra", "{line}");
        }
        assert_eq!(
            (place.read("f"), place.read("f.bak")),
            ("newer\n".into(), "new\n".into())
        );
    }

    /// A junction is deleted, never what it leads to; the same for one further in.
    #[test]
    #[cfg(windows)]
    fn rm_stops_at_junctions() {
        let place = Place::new();
        place.file("target/precious", "precious\n");
        for (link, line) in [
            ("link", "rm -rf link"),
            ("a/b/link", "rm -rf a"),
            ("a/b/link", "rm -r a"),
            ("a/b/link", "rm -rfv a"),
            ("a/b/link", "find a -delete"),
        ] {
            let at = place.path().join(link);
            std::fs::create_dir_all(at.parent().expect("a folder")).expect("folders");
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(at.to_string_lossy().replace('/', "\\"))
                .arg(place.path().join("target"))
                .output()
                .expect("cmd");
            assert!(made.status.success(), "{made:?}");
            let done = place.sh(line);
            assert!(!place.has(link) && !place.has("a"), "{line}: {done:?}");
            assert_eq!(place.read("target/precious"), "precious\n", "{line}");
        }
    }

    /// One file that can't be deleted: a message, a status, and the rest of the disk as it was.
    #[test]
    #[cfg(windows)]
    fn rm_says_what_stays() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let place = Place::new();
        let path = place.file("a/held", "x");
        let held = std::fs::File::options()
            .read(true)
            .share_mode(1)
            .open(path)
            .expect("open");
        let done = place.sh("rm -rf a");
        assert!(
            done.status == 1 && done.err.contains("rm: cannot remove"),
            "{done:?}"
        );
        assert!(place.has("a/held"));
        drop(held);
        place.out("rm -rf a");
        assert!(!place.has("a"));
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

#[test]
fn cat_into_a_file_it_reads() {
    let place = Place::new();
    for line in [
        "cat a b > b",
        "cat > b a b",
        "cat a b >> b",
        "cat a b >| b",
        "cat a b &> b",
        "cat a b >& b",
        "cat -n -- a ./b > b",
        "cat a \"$PWD/b\" > b",
        "cat < b > b",
        "cat a - < b > b",
    ] {
        place.file("a", "a\n");
        place.file("b", "b\n");
        let done = place.sh(line);
        assert_eq!(done.status, 1, "{line}: {done:?}");
        assert_eq!(place.read("b"), "b\n", "{line}");
        assert!(
            done.err.contains("input file is output file"),
            "{line}: {done:?}"
        );
    }
    // Nothing to lose, or another file.
    for (line, file, want) in [
        ("cat a > b", "b", "a\n"),
        ("cat a >> b", "b", "b\na\n"),
        ("cat a b > c; cat c", "c", "a\nb\n"),
        ("> c; cat c > c", "c", ""),
        ("cat() { echo mine; }; cat b > b", "b", "mine\n"),
        ("echo b > b", "b", "b\n"),
    ] {
        place.file("a", "a\n");
        place.file("b", "b\n");
        assert_eq!(place.sh(line).status, 0, "{line}");
        assert_eq!(place.read(file), want, "{line}");
    }
}

#[test]
fn output_files_are_emptied() {
    let place = Place::new();
    for (line, want) in [
        ("> f", ""),
        ("true > f", ""),
        ("x=1 > f", ""),
        ("echo new > f", "new\n"),
        ("echo new >| f", "new\n"),
        ("echo new &> f", "new\n"),
        ("echo new > f 2>&1", "new\n"),
        ("echo new > f 2> f", "new\n"),
        ("echo one > f > g", ""),
        // bash reads the line first and empties the file then.
        ("echo $(cat f) > f", "old text\n"),
        ("{ echo one; echo two > /dev/stdout; } > f", "one\ntwo\n"),
        ("(echo new) > f", "new\n"),
        ("echo new | sort > f", "new\n"),
        ("exec > f; echo new", "new\n"),
    ] {
        place.file("f", "old text\n");
        assert_eq!(place.sh(line).status, 0, "{line}");
        assert_eq!(place.read("f"), want, "{line}");
    }
}
