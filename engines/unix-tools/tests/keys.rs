//! What is typed or pasted at the prompt, through a real console.

mod common;

use common::{PROMPT, Place};

#[test]
fn characters_without_a_key() {
    let place = Place::new();
    let mut console = place.console();
    // Windows' console sends those that are no letters and have no key of their own as Alt codes.
    let text = "äöü ß € „x“ – … 你好 →";
    console.enter(&format!("printf %s '{text}' > out; echo do''ne"));
    console.wait_for("done");
    console.wait_for(PROMPT);
    assert_eq!(place.read("out"), text);
}
