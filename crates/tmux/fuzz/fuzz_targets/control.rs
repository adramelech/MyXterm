//! What a host sends in control mode, in arbitrary chunks. Must never panic, and what is read doesn't depend on where
//! the chunks end. A pane's output, answers and pictures never grow.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_tmux::control::{Event, Opening, Parser, TitleFilter};
use myxterm_tmux::{command, paint};

/// Everything read from `input` in pieces of `step` bytes: output by pane, the rest by its text.
fn read(input: &[u8], step: usize) -> Vec<(String, Vec<u8>)> {
    let mut parser = Parser::default();
    let mut all: Vec<(String, Vec<u8>)> = Vec::new();
    let mut title = TitleFilter::default();
    for chunk in input.chunks(step) {
        let mut chunk = chunk.to_vec();
        parser.feed(&mut chunk, &mut |e| {
            let (what, bytes) = match e {
                Event::Output { pane, bytes } => {
                    let mut kept = 0;
                    title.feed(bytes, &mut |b| kept += b.len());
                    // An escape byte held back at the end of the chunk before may come with this one.
                    assert!(kept <= bytes.len() + 2, "{kept} of {}", bytes.len());
                    let _ = paint::leaves_alternate(bytes);
                    (format!("out {pane}"), bytes)
                }
                Event::Reply(b) => ("reply".to_owned(), b),
                other => (format!("{other:?}"), &b""[..]),
            };
            match all.last_mut() {
                Some(last) if last.0 == what && !bytes.is_empty() => last.1.extend_from_slice(bytes),
                _ if bytes.is_empty() && (what.starts_with("out") || what == "reply") => {}
                _ => all.push((what, bytes.to_vec())),
            }
        });
    }
    all
}

fuzz_target!(|data: &[u8]| {
    let Some((&cut, input)) = data.split_first() else {
        return;
    };
    let step = usize::from(cut % 23) + 1;
    let whole = read(input, input.len().max(1));
    assert_eq!(whole, read(input, step));
    let got: usize = whole.iter().map(|e| e.1.len()).sum();
    assert!(got <= input.len(), "more than was sent");

    let mut screen = Vec::new();
    let mut opening = Opening::default();
    for chunk in input.chunks(step) {
        if opening.feed(chunk, &mut screen).is_some_and(|at| {
            assert!(at <= chunk.len());
            true
        }) {
            break;
        }
    }

    let text = String::from_utf8_lossy(input);
    let _ = command::hello(&text);
    let _ = command::opened(&text);
    let _ = text.lines().filter_map(command::window).count();
    if let Some(state) = paint::State::read(input) {
        let n = paint::full(&state, input, input, input, input).len();
        assert!(n <= 1 << 20 || n <= 64 * input.len(), "{n} bytes to draw {}", input.len());
        let _ = paint::screen(&state, input, input);
    }
});
