/// Spaced out, a small file of deep brackets grows by a lot: past this it is shown as it is.
const MAX_OUT: usize = 16 << 20;

/// Valid JSON with one value per line. Only the white space between the tokens changes: the order of the keys, repeated
/// keys and the digits of numbers are the file's. `None`: not valid, nested deeper than 128, or too long.
pub(crate) fn spaced(json: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(json).ok()?;
    let mut out = String::with_capacity(json.len() * 2);
    let mut depth = 0usize;
    let mut chars = json.chars().peekable();
    let mut in_string = false;
    let line = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    while let Some(c) = chars.next() {
        if out.len() > MAX_OUT {
            return None;
        }
        if in_string {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                while chars.next_if(|c| c.is_ascii_whitespace()).is_some() {}
                match chars.next_if(|n| matches!(n, '}' | ']')) {
                    Some(end) => out.push(end),
                    None => {
                        depth += 1;
                        line(&mut out, depth);
                    }
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                line(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_ascii_whitespace() => {}
            c => out.push(c),
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_space_between_tokens_changes() {
        let raw =
            r#"{"b":1.10,"a":[ ],"b":[1,{"x y":"a, {b}: \"c\" \\"}],"n":12345678901234567890123}"#;
        let want = r#"{
  "b": 1.10,
  "a": [],
  "b": [
    1,
    {
      "x y": "a, {b}: \"c\" \\"
    }
  ],
  "n": 12345678901234567890123
}"#;
        assert_eq!(spaced(raw).as_deref(), Some(want));
        assert_eq!(spaced(want).as_deref(), Some(want));
    }

    #[test]
    fn what_is_not_json_is_left_alone() {
        assert_eq!(spaced("{a: 1}"), None);
        assert_eq!(spaced("{} {}"), None);
        assert_eq!(spaced(&"[".repeat(100_000)), None);
        let deep = format!("{}{}", "[".repeat(120), "]".repeat(120));
        let wide = format!("[{}1]", format!("{deep},").repeat(3000));
        assert_eq!(spaced(&wide), None, "would be far larger than the file");
    }
}
