//! What the host answers when the server is started: never a panic, and never the key in the text that is shown.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_mosh::SessionKey;
use myxterm_mosh::start::{Ports, StartError, answer, shown};

fuzz_target!(|data: &[u8]| {
    let cut = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    let (out, err) = data.split_at(cut);
    for text in [shown(out), shown(err)] {
        assert!(!text.contains("MOSH CONNECT") && text.chars().count() <= 500);
        assert!(!text.contains(char::is_control));
        // A longer word that was cut may look like a key.
        assert!(
            text.chars().count() == 500
                || !text
                    .split(' ')
                    .any(|w| SessionKey::from_text(w.as_bytes()).is_ok())
        );
    }
    if let Err(StartError::Failed(t) | StartError::NoUtf8(t)) =
        answer(out, err, Some(1), Ports::default())
    {
        assert!(!t.contains("MOSH CONNECT"));
    }
});
