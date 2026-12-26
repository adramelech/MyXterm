//! Best-effort hints that a line holds a secret (TERM-125, review CMD_HISTORY_R1 B1). The command history drops such
//! lines; a missed secret stays in memory only. Pure functions: no I/O, no allocation beyond lowercasing.

/// Words that make the text before the typed part a secret prompt (`Password:`, `Token: `, `Enter PIN`).
const PROMPT_WORDS: [&str; 9] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "key",
    "pin",
    "otp",
    "code",
];

/// The same in other languages, wherever they stand in the question.
const PROMPT_PARTS: [&str; 16] = [
    "passwort",
    "kennwort",
    "mot de passe",
    "contraseña",
    "clave",
    "senha",
    "парол",
    "hasło",
    "wachtwoord",
    "parola",
    "סיסמ",
    "كلمة المرور",
    "密码",
    "密碼",
    "口令",
    "パスワード",
];

/// True when `prompt` (the text on the row before what the user typed) asks for something secret. Only the last 80
/// characters count: a long shell prompt with a path like `~/keys` is not a question, the end of it is.
pub fn prompt_is_secret(prompt: &str) -> bool {
    let tail: String = {
        let chars: Vec<char> = prompt.chars().collect();
        chars[chars.len().saturating_sub(80)..].iter().collect()
    };
    let t = tail.to_lowercase();
    // A shell prompt ends in `$ `, `# `, `% ` or `> `: what came before is the prompt's own text (user, host, path).
    let question = match t.trim_end().rfind(['$', '#', '%', '>']) {
        Some(i) if t.trim_end().len() - i <= 1 => return false,
        _ => t,
    };
    PROMPT_PARTS.iter().any(|p| question.contains(p))
        || words(&question).any(|w| {
            PROMPT_WORDS
                .iter()
                .any(|p| w == *p || w.ends_with(p) && w.len() <= p.len() + 4)
        })
}

/// True when the command line itself looks like it carries a secret: `-pSECRET`, `--password`, `password=`,
/// `*_TOKEN=` / `*_KEY=` / `*_SECRET=` / `*_PASSWORD=`, `Authorization:`, `IDENTIFIED BY`, or a URL with
/// `user:password@`.
pub fn line_is_secret(line: &str) -> bool {
    let l = line.to_lowercase();
    if l.contains("--password")
        || l.contains("password=")
        || l.contains("passwd=")
        || l.contains("authorization:")
        || l.contains("identified by")
        || l.contains("--token")
        || l.contains("token=")
        || l.contains("secret=")
        || l.contains("_key=")
    {
        return true;
    }
    // `mysql -pSECRET` (a bare `-p` asks for the password: fine).
    if line.split_whitespace().any(|w| {
        w.len() > 2
            && w.starts_with("-p")
            && !w.starts_with("-p=")
            && w[2..].chars().all(|c| !c.is_whitespace())
            && !w.starts_with("-port")
    }) {
        return true;
    }
    // `scheme://user:password@host`
    if let Some(i) = l.find("://") {
        let rest = &l[i + 3..];
        let auth = rest.split(['/', ' ']).next().unwrap_or("");
        if let Some(at) = auth.rfind('@')
            && auth[..at].contains(':')
        {
            return true;
        }
    }
    false
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_prompts_are_recognised_and_shell_prompts_are_not() {
        for p in [
            "Password: ",
            "[sudo] password for admin: ",
            "Enter passphrase for key '/home/a/.ssh/id_ed25519': ",
            "Token: ",
            "AWS Secret Access Key [None]: ",
            "Enter PIN: ",
            "Verification code: ",
            "Enter OTP: ",
        ] {
            assert!(prompt_is_secret(p), "{p:?}");
        }
        for p in [
            "admin@web1:~$ ",
            "root@db:/etc/keys# ",
            "PS C:\\Users\\a> ",
            "~/src/token-service % ",
            "mysql> ",
            "",
        ] {
            assert!(!prompt_is_secret(p), "{p:?}");
        }
    }

    #[test]
    fn secret_looking_command_lines_are_recognised() {
        for l in [
            "mysql -u root -pS3cret db",
            "curl -H 'Authorization: Bearer abc' https://x",
            "export GITHUB_TOKEN=ghp_x",
            "export AWS_SECRET_ACCESS_KEY=abc",
            "psql postgres://app:hunter2@db/app",
            "CREATE USER a IDENTIFIED BY 'x';",
            "tool --password hunter2",
            "tool --token=abc",
        ] {
            assert!(line_is_secret(l), "{l:?}");
        }
        for l in [
            "ls -la",
            "mysql -u root -p db",
            "ssh -p 2222 host",
            "git clone https://github.com/a/b",
            "ssh user@host",
            "ps -p 123",
        ] {
            assert!(!line_is_secret(l), "{l:?}");
        }
    }
}
