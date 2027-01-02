//! What MyXterm sends to a Hyper-V host, for a trial on a real one (`.github/workflows/hyperv.yml`): prints the command of
//! the list, or reads an answer on standard input and prints it, or the command of an act for the machine of a name in it.
//!
//! `hyperv list` · `hyperv show < answer` · `hyperv start|shutdown|off NAME < answer` · `hyperv done < answer`

use myxterm_virt::hyperv::{Act, act, list, parse, parse_act};
use std::io::Read;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args == ["list"] {
        println!("{}", list());
        return Ok(());
    }
    let mut answer = Vec::new();
    (std::io::stdin().read_to_end(&mut answer)).map_err(|e| e.to_string())?;
    let what = match args[..] {
        ["show"] => {
            println!("{:#?}", parse(&answer).map_err(|t| format!("{t:?}"))?);
            return Ok(());
        }
        ["done"] => return parse_act(&answer).map_err(|t| format!("{t:?}")),
        ["start", _] => Act::Start,
        ["shutdown", _] => Act::Shutdown,
        ["off", _] => Act::TurnOff,
        _ => return Err("list, show, done, or start, shutdown, off and a name".into()),
    };
    let all = parse(&answer).map_err(|t| format!("{t:?}"))?;
    let m = (all.list.iter().find(|m| m.name == args[1])).ok_or("no machine of that name")?;
    println!("{}", act(what, m));
    Ok(())
}
