# SSH certificates

A certificate is a public key signed by an authority. It says who the key is for and until when. Companies use them so
that nobody has to copy keys to servers or compare fingerprints. MyXterm's built-in SSH engine takes both kinds: yours,
to sign in, and the server's, to prove which host it is. A tab that uses the system OpenSSH follows OpenSSH's own rules.

## Sign in with a certificate

MyXterm finds the certificate in three places:

- **Beside the key.** For `~/.ssh/id_ed25519` it looks for `~/.ssh/id_ed25519-cert.pub`, as OpenSSH does.
- **In the session.** Session editor > Advanced > **Certificate file**. The private key can be the session's key file or
  one in your SSH agent. With a file chosen here, the files beside the keys are not looked for.
- **In the SSH agent**, if it holds one.

The certificate is offered first, then the plain key. A certificate found by itself waits behind all plain keys if it
has expired, names other users, or comes from an authority whose certificate this server has just refused. So it
doesn't use up the server's attempts.

After the sign-in the tab names the certificate, the users it is for ("principals"), its end date and any limits in it,
such as a fixed command or no terminal.

If the server refuses a certificate, MyXterm says what it can see from here:

| What it says | What to do |
|---|---|
| It expired, by this computer's clock | Get a new certificate. Check the clock if the date looks wrong. |
| It is valid only from a later date | Check the computer's clock. |
| It is for other users than the one you sign in as | Change the user name, or get a certificate for this user. |
| It names nobody it is for | Get one with your user name: servers refuse it. |
| The server may not trust the authority | The server's `TrustedUserCAKeys` is missing this authority. |

The server doesn't tell the reason itself, so these are the likely ones.

## Trust hosts through their authority

Put the authority's public key into `known_hosts`, for the hosts it signs:

    @cert-authority *.example.com ssh-ed25519 AAAA...

A host that this line covers and that presents a good certificate is trusted without a question. Good means: signed by
that key (not with SHA-1), a host certificate, valid now, no unknown conditions, and made for the name you connect to.
`@revoked` lines for the authority or for the host's key always win.

**When the certificate is missing or not good**, the key itself decides, as in OpenSSH. If it is recorded for the host,
the tab connects. If it isn't, a card says what is wrong and asks. Enter never answers it. If the bad certificate came
from the authority named for this host, the key can be trusted once but not saved: the cure is a new certificate. A
certificate that names this authority but whose signature doesn't verify, or can't be checked by this version, is refused
without a question.

**If a key is already recorded for the host**, MyXterm asks only for a certificate of the same type of key (Ed25519,
ECDSA, RSA). So the recorded key goes on working when the host gets a certificate for another type. To move such a host
to its certificate, remove its recorded key.

**Saved passwords and one-time codes** go to a host trusted through its certificate only if

- the certificate names the host exactly, not through a pattern such as `*.example.com`, and
- `known_hosts` has no line for the host with another key, or with a key it can't read.

Otherwise the tab connects, says why, and asks you to type the password.

## Limits

- `/etc/ssh/ssh_known_hosts` is not read, and neither are key revocation lists (`RevokedHostKeys`, KRL files). Only
  `@revoked` lines count.
- A host's key that you save, or that an AI agent's grant pins, stays trusted after the certificate has expired. Remove
  it to go back to the certificate alone.
- Certificates beside your keys and in the agent can't be switched off for one session.
- There is no switch yet that refuses every host without a certificate.
- Mosh sessions with this computer's `mosh` use the system's `ssh`, which finds the certificate beside the key; they have no "Certificate file".
- "Run on hosts" uses the certificate chosen in the target's session, not the one of a jump host's session.
- A path for the system OpenSSH can't contain a double quote or `${`.
