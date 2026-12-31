//! Files that look like a secret get no draft unless the person asks for one. Best effort: a password in an ordinary configuration
//! file isn't recognised. A wrong guess costs a press, so it rather says yes.

/// Whole names, in small letters.
const NAMES: &[&str] = &[
    ".authinfo",
    ".boto",
    ".dockercfg",
    ".env",
    ".envrc",
    ".git-credentials",
    ".htdigest",
    ".htpasswd",
    ".my.cnf",
    ".mylogin.cnf",
    ".netrc",
    ".npmrc",
    ".pgpass",
    ".pypirc",
    ".s3cfg",
    ".vault_pass",
    "_netrc",
    "chap-secrets",
    "gshadow",
    "gshadow-",
    "kubeconfig",
    "master.passwd",
    "opasswd",
    "pap-secrets",
    "pgpass.conf",
    "sasl_passwd",
    "shadow",
    "shadow-",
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
    "aws_secret_access_key",
    // Lines of `shadow`, wherever they were copied to.
    ":$1$",
    ":$5$",
    ":$6$",
    ":$y$",
    ":$2a$",
    ":$2b$",
    ":$2y$",
    // WireGuard.
    "\nPrivateKey",
    "\nPresharedKey",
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
        matches!(w, "token" | "tokens" | "apikey" | "apikeys" | "privkey")
            || ["secret", "credential", "password", "passphrase"]
                .iter()
                .any(|p| w.starts_with(p))
    };
    NAMES.contains(&before)
        || end(before)
        || keyfile
        || name.starts_with(".env.")
        || name.split(|c: char| !c.is_alphanumeric()).any(word)
        // `/run/secrets/db`; the config of `.kube`, `.docker` and `.aws` does hold them.
        || parts.any(|p| {
            FOLDERS.contains(&p) && !(p == ".ssh" && PUBLIC.contains(&name))
        })
}

/// `text` has a secret in it that can be told by its form.
pub fn text_is_secret(text: &str) -> bool {
    TEXT.iter().any(|t| text.contains(t))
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
        ] {
            assert!(text_is_secret(t), "{t}");
        }
        for t in [
            "",
            "-----BEGIN CERTIFICATE-----",
            "ssl_certificate_key /etc/ssl/private/x.key;",
            "echo $6",
        ] {
            assert!(!text_is_secret(t), "{t}");
        }
    }
}
