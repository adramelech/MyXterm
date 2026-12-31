//! The servers without the app, for tests against real devices and clients:
//! `serve <folder> <address> [tftp-port|-] [http-port|-] [up] [overwrite] [card=<name>] [only=<list>]`. Ends with
//! Enter or at the end of the input.

use myxterm_net_servers::{Clients, Common, Env, Files, Tftp, clients::Net, start};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |w: &str| args.iter().any(|a| a == w);
    let value = |w: &str| args.iter().find_map(|a| a.strip_prefix(w)).unwrap_or("");
    let port = |i: usize| args.get(i).and_then(|p| p.parse::<u16>().ok());
    let ip = args
        .get(1)
        .and_then(|a| a.parse().ok())
        .expect("an address of this computer");
    let own = Net {
        addr: ip,
        prefix: 24,
    };
    let common = Common {
        ip,
        card: value("card=").into(),
        clients: Clients::parse(value("only="), own, false).expect("a list of addresses"),
        stop_after: None,
    };
    let files = Files {
        folder: args.first().expect("a folder").into(),
        env: Env::default(),
        tftp: port(2).map(|port| Tftp {
            port,
            uploads: has("up"),
            overwrite: has("overwrite"),
        }),
        http: port(3),
    };
    let run = start(common, || files.services(), |e| println!("{e:?}")).expect("thread");
    let _ = std::io::stdin().read_line(&mut String::new());
    run.stop();
    std::thread::sleep(std::time::Duration::from_secs(1));
}
