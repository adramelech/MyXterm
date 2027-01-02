//! Files that look like a secret get no draft unless the person asks for one. Best effort: a password in an ordinary configuration
//! file isn't recognised. A wrong guess costs a press, so it rather says yes.

/// Whole names, in small letters.
const NAMES: &[&str] = &[
    ".authinfo",
    ".bash_history",
    ".boto",
    ".dockercfg",
    ".env",
    ".envrc",
    ".git-credentials",
    ".htdigest",
    ".htpasswd",
    ".my.cnf",
    ".mysql_history",
    ".mylogin.cnf",
    ".netrc",
    ".npmrc",
    ".pgpass",
    ".psql_history",
    ".pypirc",
    ".s3cfg",
    ".vault_pass",
    ".zsh_history",
    "_netrc",
    "auth.json",
    "chap-secrets",
    "gshadow",
    "gshadow-",
    "htdigest",
    "htpasswd",
    "kubeconfig",
    "kubeconfig.json",
    "kubeconfig.yaml",
    "kubeconfig.yml",
    "master.passwd",
    "opasswd",
    "pap-secrets",
    "pgpass.conf",
    "sasl_passwd",
    "shadow",
    "shadow-",
    "smbpasswd",
    "wp-config.php",
    "wpa_supplicant.conf",
];

const ENDS: &[&str] = &[
    "age",
    "asc",
    "env",
    "gpg",
    "jks",
    "jwk",
    "kdbx",
    "key",
    "keystore",
    "keytab",
    "kubeconfig",
    "nmconnection",
    "ovpn",
    "p12",
    "pem",
    "pfx",
    "pgp",
    "ppk",
    "tfstate",
    "tfvars",
];

/// Everything in them, but what [`PUBLIC`] names.
const FOLDERS: &[&str] = &[
    ".aws",
    ".docker",
    ".gnupg",
    ".kube",
    ".ssh",
    "private",
    "secrets",
    "system-connections",
    "wireguard",
];

const PUBLIC: &[&str] = &["authorized_keys", "config", "known_hosts"];

/// What only a secret has in it.
const TEXT: &[&str] = &[
    "PRIVATE KEY-----",
    "PRIVATE KEY BLOCK-----",
    "PuTTY-User-Key-File-",
    "AGE-SECRET-KEY-1",
    // A password's hash: a line of `shadow`, `enable secret 5 $1$…`, `encrypted-password "$6$…"`.
    "$1$",
    "$5$",
    "$6$",
    "$8$",
    "$9$",
    "$14$",
    "$y$",
    "$2a$",
    "$2b$",
    "$2y$",
    "$apr1$",
    "$argon2",
    // Tokens that say what they are.
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    // WireGuard.
    "\nPrivateKey",
    "\nPresharedKey",
];

/// The same in capitals or small letters.
const ANY_CASE: &[&str] = &[
    "aws_secret_access_key",
    "client-key-data:",
    "authorization: bearer ",
    "authorization: basic ",
];

/// The file at `path` looks like one by its name or its folder.
pub fn path_is_secret(path: &str) -> bool {
    let path = path.to_lowercase();
    let mut parts = path.rsplit(['/', '\\']);
    let name = parts.next().unwrap_or_default();
    if name.ends_with(".pub") {
        return false;
    }
    let end = |n: &str| (n.rsplit_once('.')).is_some_and(|(_, e)| ENDS.contains(&e));
    // `terraform.tfstate.backup`, `server.key~`.
    let before = name.trim_end_matches('~');
    let before = [".bak", ".backup", ".old", ".orig", ".save"]
        .iter()
        .find_map(|e| before.strip_suffix(e))
        .unwrap_or(before);
    let keyfile = ["id_", "ssh_host_"].iter().any(|p| name.starts_with(p))
        && ["rsa", "dsa", "ed25519"].iter().any(|k| name.contains(k));
    let word = |w: &str| {
        matches!(
            w,
            "token" | "tokens" | "apikey" | "apikeys" | "privkey" | "privatekey" | "creds"
        ) || ["secret", "credential", "password", "passphrase"]
            .iter()
            .any(|p| w.starts_with(p))
    };
    NAMES.contains(&before)
        || end(before)
        || keyfile
        || name.starts_with(".env.")
        || name.split(|c: char| !c.is_alphanumeric()).any(word)
        || ["api", "private", "access"].iter().any(|w| {
            ["_key", "-key", ".key"].iter().any(|k| name.contains(&format!("{w}{k}")))
        })
        // `/run/secrets/db`; the config of `.kube`, `.docker` and `.aws` does hold them.
        || parts.any(|p| {
            FOLDERS.contains(&p) && !(p == ".ssh" && PUBLIC.contains(&name))
        })
}

/// `text` has a secret in it that can be told by its form.
pub fn text_is_secret(text: &str) -> bool {
    TEXT.iter().any(|t| text.contains(t))
        || ANY_CASE.iter().any(|t| has_any_case(text, t))
        || has_cloud_key(text)
        || has_login_in_address(text)
}

/// `what` is in small letters.
fn has_any_case(text: &str, what: &str) -> bool {
    let (text, what) = (text.as_bytes(), what.as_bytes());
    let (small, big) = (what[0], what[0].to_ascii_uppercase());
    (0..text.len()).any(|i| {
        (text[i] == small || text[i] == big)
            && (text.get(i..i + what.len())).is_some_and(|t| t.eq_ignore_ascii_case(what))
    })
}

/// `AKIA` and 16 capitals or digits.
fn has_cloud_key(text: &str) -> bool {
    text.match_indices("AKIA").any(|(i, _)| {
        let rest = &text.as_bytes()[i + 4..];
        rest.len() >= 16
            && (rest[..16].iter()).all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    })
}

/// `postgres://user:password@host`.
fn has_login_in_address(text: &str) -> bool {
    text.match_indices("://").any(|(i, m)| {
        let rest = &text[i + m.len()..];
        // A name and a password are short; the look ahead stays so too.
        let end = (rest.bytes().take(300)).position(|b| {
            b.is_ascii_whitespace() || matches!(b, b'/' | b'"' | b'\'' | b'<' | b'>')
        });
        let end = end.unwrap_or(rest.len().min(300));
        let login = rest.as_bytes()[..end].rsplitn(2, |b| *b == b'@').nth(1);
        login
            .is_some_and(|l| (l.iter().position(|b| *b == b':')).is_some_and(|at| at + 1 < l.len()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_secrets() {
        for p in [
            "/srv/app/.env",
            "/srv/app/.env.production",
            "/srv/app/prod.env",
            "/etc/shadow",
            "/etc/shadow-",
            "/etc/ssl/private/web.crt",
            "/etc/nginx/web.key",
            "/etc/nginx/WEB.KEY.bak",
            "/etc/ssh/ssh_host_ed25519_key",
            "/home/a/.ssh/id_rsa",
            "/home/a/.ssh/work",
            "/home/a/.kube/config",
            "/home/a/.pgpass",
            "/run/secrets/db",
            "/etc/wireguard/wg0.conf",
            "/srv/terraform.tfstate.backup",
            "/srv/secrets.yaml",
            "/srv/db_password.txt",
            "/srv/api-token",
            r"C:\Users\a\.aws\credentials",
            "/srv/api_key.txt",
            "/srv/private_key.txt",
            "/srv/privatekey",
            "/srv/creds.json",
            "/etc/nginx/htpasswd",
            "/etc/samba/smbpasswd",
            "/home/a/.bash_history",
            "/srv/auth.json",
            "/srv/kubeconfig.yaml",
        ] {
            assert!(path_is_secret(p), "{p}");
        }
        for p in [
            "/etc/passwd",
            "/etc/nginx/nginx.conf",
            "/etc/ssh/sshd_config",
            "/etc/ssh/ssh_host_ed25519_key.pub",
            "/home/a/.ssh/config",
            "/home/a/.ssh/authorized_keys",
            "/home/a/.ssh/id_rsa.pub",
            "/srv/tokenizer.py",
            "/srv/environment.yml",
            "/srv/keyboard.txt",
            "/srv/private.html",
            "",
        ] {
            assert!(!path_is_secret(p), "{p}");
        }
    }

    #[test]
    fn texts_with_secrets() {
        for t in [
            "x\n-----BEGIN OPENSSH PRIVATE KEY-----\n",
            "-----BEGIN PRIVATE KEY-----",
            "-----BEGIN PGP PRIVATE KEY BLOCK-----",
            "root:$6$abc$def:19000:0:99999:7:::",
            "aws_secret_access_key = x",
            "[Interface]\nPrivateKey = x",
            "export AWS_SECRET_ACCESS_KEY=x",
            "enable secret 5 $1$abc$def",
            "username ops secret 9 $9$abc",
            "encrypted-password \"$6$abc$def\";",
            "user:$apr1$abc$def",
            "$argon2id$v=19$m=65536",
            "    client-key-data: LS0t",
            "curl -H 'authorization: bearer abc'",
            "TOKEN=ghp_abc",
            "id = AKIAIOSFODNN7EXAMPLE",
            "url = postgres://app:pw@db.example/app",
            "redis://:pw@cache.example",
        ] {
            assert!(text_is_secret(t), "{t}");
        }
        for t in [
            "",
            "-----BEGIN CERTIFICATE-----",
            "ssl_certificate_key /etc/ssl/private/x.key;",
            "echo $6",
            "awk '{ print $1, $9 }'",
            "proxy_pass http://127.0.0.1:8080;",
            "ssh://git@host.example:22/x",
            "https://a.example/@user:1",
            "AKIA is a prefix",
            "\u{e9}://\u{e9}\u{e9}",
        ] {
            assert!(!text_is_secret(t), "{t}");
        }
    }
}
