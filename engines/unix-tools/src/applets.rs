//! The commands in this program: their names and how each is called.

use std::ffi::OsString;

use crate::{guards, start};

/// Runs a command; the first argument is its name.
type Run = fn(Vec<OsString>) -> i32;

/// One of our commands. `app` describes the options of a uutils command, for [`guards`] and [`start::rewrite`].
pub struct Applet {
    pub name: &'static str,
    crate_name: &'static str,
    app: Option<fn() -> clap::Command>,
    run: Run,
}

macro_rules! uutils {
    ($(($name:literal, $krate:ident),)*) => {
        &[$(Applet {
            name: $name,
            crate_name: stringify!($krate),
            app: Some($krate::uu_app),
            run: |args| $krate::uumain(args.into_iter()),
        },)*]
    };
}

#[rustfmt::skip]
const COREUTILS: &[Applet] = uutils![
    ("arch", uu_arch),
    ("b2sum", uu_b2sum),
    ("base32", uu_base32),
    ("base64", uu_base64),
    ("basename", uu_basename),
    ("basenc", uu_basenc),
    ("cat", uu_cat),
    ("cksum", uu_cksum),
    ("comm", uu_comm),
    ("cp", uu_cp),
    ("csplit", uu_csplit),
    ("cut", uu_cut),
    ("date", uu_date),
    ("dd", uu_dd),
    ("df", uu_df),
    ("dir", uu_dir),
    ("dircolors", uu_dircolors),
    ("dirname", uu_dirname),
    ("du", uu_du),
    ("echo", uu_echo),
    ("env", uu_env),
    ("expand", uu_expand),
    ("expr", uu_expr),
    ("factor", uu_factor),
    ("false", uu_false),
    ("fmt", uu_fmt),
    ("fold", uu_fold),
    ("head", uu_head),
    ("hostid", uu_hostid),
    ("hostname", uu_hostname),
    ("join", uu_join),
    ("link", uu_link),
    ("ln", uu_ln),
    ("ls", uu_ls),
    ("md5sum", uu_md5sum),
    ("mkdir", uu_mkdir),
    ("mktemp", uu_mktemp),
    ("mv", uu_mv),
    ("nl", uu_nl),
    ("nproc", uu_nproc),
    ("numfmt", uu_numfmt),
    ("od", uu_od),
    ("paste", uu_paste),
    ("pr", uu_pr),
    ("printenv", uu_printenv),
    ("printf", uu_printf),
    ("pwd", uu_pwd),
    ("readlink", uu_readlink),
    ("realpath", uu_realpath),
    ("rm", uu_rm),
    ("rmdir", uu_rmdir),
    ("seq", uu_seq),
    ("sha1sum", uu_sha1sum),
    ("sha224sum", uu_sha224sum),
    ("sha256sum", uu_sha256sum),
    ("sha384sum", uu_sha384sum),
    ("sha512sum", uu_sha512sum),
    ("shred", uu_shred),
    ("shuf", uu_shuf),
    ("sleep", uu_sleep),
    ("sort", uu_sort),
    ("split", uu_split),
    ("sum", uu_sum),
    ("sync", uu_sync),
    ("tac", uu_tac),
    ("tail", uu_tail),
    ("tee", uu_tee),
    ("test", uu_test),
    ("timeout", uu_timeout),
    ("touch", uu_touch),
    ("tr", uu_tr),
    ("true", uu_true),
    ("truncate", uu_truncate),
    ("tsort", uu_tsort),
    ("tty", uu_tty),
    ("uname", uu_uname),
    ("unexpand", uu_unexpand),
    ("uniq", uu_uniq),
    ("unlink", uu_unlink),
    ("uptime", uu_uptime),
    ("vdir", uu_vdir),
    ("wc", uu_wc),
    ("whoami", uu_whoami),
    ("yes", uu_yes),
];

/// The commands that don't come from uutils' coreutils.
const OTHERS: &[Applet] = &[
    Applet {
        name: "[",
        crate_name: "uu_test",
        app: None,
        run: |args| uu_test::uumain(args.into_iter()),
    },
    Applet {
        name: "cmp",
        crate_name: "",
        app: None,
        run: cmp,
    },
    Applet {
        name: "diff",
        crate_name: "",
        app: None,
        run: diff,
    },
    Applet {
        name: "egrep",
        crate_name: "uu_grep",
        app: None,
        run: |args| grep_as(args, "-E"),
    },
    Applet {
        name: "fgrep",
        crate_name: "uu_grep",
        app: None,
        run: |args| grep_as(args, "-F"),
    },
    Applet {
        name: "find",
        crate_name: "",
        app: None,
        run: find_files,
    },
    Applet {
        name: "grep",
        crate_name: "uu_grep",
        app: None,
        run: |args| uu_grep::uumain(args.into_iter()),
    },
    Applet {
        name: "sed",
        crate_name: "",
        app: None,
        run: |args| sed::sed::uumain(args.into_iter()),
    },
    Applet {
        name: "xargs",
        crate_name: "",
        app: None,
        run: xargs,
    },
];

/// Every command name, for the shell and for the list in Settings.
pub fn names() -> impl Iterator<Item = &'static str> {
    COREUTILS.iter().chain(OTHERS).map(|applet| applet.name)
}

/// The command called `name`.
pub fn find(name: &str) -> Option<&'static Applet> {
    COREUTILS
        .iter()
        .chain(OTHERS)
        .find(|applet| applet.name == name)
}

/// Runs the command named by `args[0]`. This process does nothing else.
pub fn run(mut args: Vec<OsString>) -> i32 {
    let Some(applet) = args.first().and_then(|name| name.to_str()).and_then(find) else {
        return 127;
    };
    // This program was started as `myxterm-unix.exe NAME …`: messages begin with NAME.
    uucore::set_utility_is_second_arg();
    uucore_of_sed::set_utility_is_second_arg();
    // A reader that has seen enough (`seq 1000000 | head -n1`) ends the writer without a word.
    uucore::panic::mute_sigpipe_panic();
    let _empty = match null_device(applet.name, &mut args) {
        Ok(empty) => empty,
        Err(code) => return code,
    };
    if !applet.crate_name.is_empty()
        && let Err(err) =
            uucore::locale::setup_localization(uucore::get_canonical_util_name(applet.crate_name))
    {
        eprintln!("{}: cannot load its messages: {err}", applet.name);
        return 99;
    }
    if let Some(app) = applet.app {
        if let Err(message) = guards::check(applet.name, app(), &args) {
            eprintln!("{message}");
            return 1;
        }
        match applet.name {
            "env" => start::rewrite(&mut args, app(), "vars", |word| {
                word.as_encoded_bytes().contains(&b'=')
            }),
            "timeout" => start::rewrite(&mut args, app(), "command", |_| false),
            _ => {}
        }
    }
    // Set before anything is started; both commands only read it.
    let _ = findutils::OWN_COMMANDS.set(start::own_command);
    let code = (applet.run)(args);
    // `exit` doesn't write out what std still holds.
    let _ = std::io::Write::flush(&mut std::io::stdout());
    code
}

/// `/dev/null` as an argument. Windows calls it `NUL`, and some commands can't open that ("Incorrect function"); they get
/// what is in it: nothing. `Err`: there is nothing to do, the status to leave with.
fn null_device(command: &str, args: &mut Vec<OsString>) -> Result<Option<EmptyFile>, i32> {
    const NULL: &str = "/dev/null";
    // diff knows the name itself and prints it in its header, as `patch` and git want it.
    if !cfg!(windows)
        || command == "diff"
        || !args[1..]
            .iter()
            .any(|arg| arg.to_string_lossy().ends_with(NULL))
    {
        return Ok(None);
    }
    let mut empty = None;
    match command {
        "cat" | "head" => {
            args.retain(|arg| arg != NULL);
            // Otherwise it would read the keyboard.
            if !args[1..]
                .iter()
                .any(|arg| !arg.as_encoded_bytes().starts_with(b"-"))
            {
                return Err(0);
            }
        }
        "cp" => {
            let last = args.len() - 1;
            for arg in args[1..last].iter_mut().filter(|arg| *arg == NULL) {
                match empty.get_or_insert_with(EmptyFile::new) {
                    Ok(file) => *arg = file.0.clone().into(),
                    Err(err) => {
                        eprintln!("cp: cannot make an empty file: {err}");
                        return Err(1);
                    }
                }
            }
        }
        _ => {}
    }
    for arg in &mut args[1..] {
        if arg == NULL {
            *arg = "NUL".into();
        } else if let Some(option) = arg
            .to_str()
            .and_then(|arg| arg.strip_suffix(NULL))
            .filter(|option| option.ends_with('='))
        {
            // `dd of=/dev/null`, `--file=/dev/null`
            *arg = format!("{option}NUL").into();
        }
    }
    Ok(empty.and_then(Result::ok))
}

/// An empty file that lives as long as the command.
struct EmptyFile(std::path::PathBuf);

impl EmptyFile {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("myxterm-unix-empty-{}", std::process::id()));
        // Never a file that is already there.
        std::fs::File::create_new(&path)?;
        Ok(Self(path))
    }
}

impl Drop for EmptyFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn grep_as(mut args: Vec<OsString>, how: &str) -> i32 {
    args.insert(1, how.into());
    uu_grep::uumain(args.into_iter())
}

/// These take their arguments as text only.
fn texts(args: &[OsString]) -> Result<Vec<&str>, i32> {
    args.iter()
        .map(|arg| {
            arg.to_str().ok_or_else(|| {
                let name = args[0].to_string_lossy();
                eprintln!(
                    "{name}: the argument '{}' isn't valid Unicode",
                    arg.to_string_lossy()
                );
                1
            })
        })
        .collect()
}

fn find_files(args: Vec<OsString>) -> i32 {
    match texts(&args) {
        Ok(args) => {
            findutils::find::find_main(&args, &findutils::find::StandardDependencies::new())
        }
        Err(code) => code,
    }
}

fn xargs(args: Vec<OsString>) -> i32 {
    match texts(&args) {
        Ok(args) => findutils::xargs::xargs_main(&args),
        Err(code) => code,
    }
}

fn diff(args: Vec<OsString>) -> i32 {
    status(diffutilslib::diff::main(args.into_iter().peekable()))
}

fn cmp(args: Vec<OsString>) -> i32 {
    status(diffutilslib::cmp::main(args.into_iter().peekable()))
}

/// `ExitCode` doesn't tell its number, so it is compared with the three that exist.
fn status(code: std::process::ExitCode) -> i32 {
    (0..=2)
        .find(|&n| code == std::process::ExitCode::from(n))
        .map_or(2, i32::from)
}
