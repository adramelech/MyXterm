//! Tries the Windows screen and hand on a real desktop. For people who test, never shipped.
//!
//! ```text
//! screen_probe look SECONDS PICTURE.bmp [duplication]   what changed, how long it took, and the last picture as a file;
//!                                                by GDI as the helper does, or by Desktop Duplication
//! screen_probe refused SECONDS PICTURE.bmp N     by Desktop Duplication, which says no for the first N seconds
//! screen_probe type PROCESS X Y TEXT             clicks at X, Y and types, only into windows of that process
//! screen_probe away SECONDS                      prints when the screen goes away and comes back
//! ```

#[cfg(not(windows))]
fn main() {
    println!("only on Windows");
}

#[cfg(windows)]
fn main() {
    windows::run();
}

#[cfg(windows)]
mod windows {
    use std::time::{Duration, Instant};

    use myxterm_keysym::{from_char, named};
    use myxterm_screen::input::Rules;
    use myxterm_screen::win::{Screen, Watch, WinDesk, be_aware, monitors};
    use myxterm_screen::{Hand, Hit, Monitor, Picture, Source};

    pub fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        println!("aware: {}", be_aware());
        let _watch = Watch::start().expect("watch");
        let all = monitors();
        println!("monitors: {all:?}");
        let Some(first) = all.iter().find(|m| m.first).cloned() else {
            return println!("no monitor");
        };
        match args[..] {
            ["look", secs, file] => look(Screen::new(first), secs, file),
            ["look", secs, file, "duplication"] => {
                look(Screen::with_duplication(first), secs, file)
            }
            ["refused", secs, file, no] => {
                myxterm_screen::win::refuse_duplication(Duration::from_secs(
                    no.parse().expect("seconds"),
                ));
                look(Screen::with_duplication(first), secs, file);
            }
            ["type", process, x, y, text] => typed(first, process, x, y, text),
            ["away", secs] => away(first, secs),
            _ => println!("look | refused | type | away"),
        }
    }

    fn picture(m: &Screen) -> Picture {
        let (w, h) = m.size();
        Picture::new(w, h).expect("size")
    }

    fn look(mut screen: Screen, secs: &str, file: &str) {
        let end = Instant::now() + Duration::from_secs(secs.parse().expect("seconds"));
        let mut p = picture(&screen);
        let (mut news, mut moves, mut points, mut tiles) = (0u32, 0usize, 0u32, 0usize);
        let mut areas = Vec::new();
        let mut last = String::new();
        while Instant::now() < end {
            let from = Instant::now();
            let r = screen.next(Duration::from_millis(500), &mut p);
            let took = from.elapsed();
            let say = format!("{:?} by {}", r.err(), screen.way());
            if say != last {
                println!("{say}");
                last = say;
            }
            if r == Ok(true) {
                if news == 0 {
                    println!("first picture after {took:?}");
                }
                news += 1;
                moves += p.moves.len();
                points += u32::from(p.pointed);
                areas.clear();
                let (w, h) = p.board.size();
                p.damage
                    .take(myxterm_picture::Rect::new(0, 0, w, h), &mut areas);
                tiles += areas
                    .iter()
                    .map(|a| usize::from(a.width.div_ceil(64)))
                    .sum::<usize>();
            }
        }
        println!("news {news}, moves {moves}, pointer {points}, tiles {tiles}");
        println!(
            "pointer: {:?} at {:?}",
            p.pointer.as_ref().map(|p| (p.size(), p.hot())),
            p.at
        );
        save(&p, file);
    }

    /// With the pointer drawn in, as a guest sees it.
    fn save(p: &Picture, file: &str) {
        let (w, h) = p.board.size();
        let whole = myxterm_picture::Rect::new(0, 0, w, h);
        let mut pixels: Vec<u8> = (0..h)
            .flat_map(|y| p.board.view().row(whole, y))
            .copied()
            .collect();
        if let Some(at) = p.placed() {
            at.draw(whole, &mut pixels);
        }
        let mut out = b"BM".to_vec();
        for v in [
            54 + pixels.len() as i32,
            0,
            54,
            40,
            w.into(),
            -i32::from(h),
            0x0020_0001,
            0,
            0,
            0,
            0,
            0,
            0,
        ] {
            out.extend(v.to_le_bytes());
        }
        out.extend(pixels);
        println!("{file}: {:?}", std::fs::write(file, out));
    }

    fn typed(m: Monitor, process: &str, x: &str, y: &str, text: &str) {
        let mut hand = Rules::new(WinDesk::only_into(process.parse().expect("process")), m);
        let (x, y) = (x.parse().expect("x"), y.parse().expect("y"));
        println!(
            "click: {:?}",
            (hand.pointer(x, y, 1), hand.pointer(x, y, 0))
        );
        std::thread::sleep(Duration::from_millis(400));
        let mut key = |sym, down| {
            for _ in 0..50 {
                let hit = hand.key(sym, down);
                if hit != Hit::Resting {
                    return hit;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Hit::Resting
        };
        let mut hits = Vec::new();
        for ch in text.chars() {
            let sym = if ch == '|' {
                Some(named::RETURN)
            } else {
                from_char(ch)
            };
            let Some(sym) = sym else { continue };
            hits.push((ch, key(sym, true)));
            key(sym, false);
        }
        // Select all and copy, with a Russian letter for C: the test window's owner looks at the clipboard of its box.
        for (sym, down) in [
            (named::CONTROL_L, true),
            (u32::from('a'), true),
            (u32::from('a'), false),
            (from_char('с').expect("letter"), true),
            (from_char('с').expect("letter"), false),
            (named::CONTROL_L, false),
        ] {
            hits.push(('^', key(sym, down)));
        }
        println!("{hits:?}");
        println!("held: {:?}", hand.held());
    }

    fn away(m: Monitor, secs: &str) {
        let start = Instant::now();
        let end = start + Duration::from_secs(secs.parse().expect("seconds"));
        let mut screen = Screen::new(m);
        let mut p = picture(&screen);
        let mut last = None;
        while Instant::now() < end {
            let now = screen.next(Duration::from_millis(200), &mut p).err();
            if last != Some(now) {
                println!("{:?} {now:?} {}", start.elapsed(), screen.way());
                last = Some(now);
            }
        }
    }
}
