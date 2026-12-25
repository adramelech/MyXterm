# Environment variables for the server

Edit session > **Advanced SSH** > **Environment variables**: one line, `NAME=value`, separated by spaces. Put a value with
spaces in quotes:

    LANG=de_DE.UTF-8 EDITOR=vim 'GREETING=hello there'

MyXterm sends them when the session signs in, before the shell or the remote command starts. Jump hosts don't get them.

**The server decides.** OpenSSH takes only the names in `AcceptEnv` in its `sshd_config`; many Linux systems allow `LANG` and
`LC_*` and nothing else. A name that isn't allowed is dropped without a message. To check, type `echo $LANG` in the session.

- At most 32 variables. Names have letters, digits and `_`.
- They are saved as plain text with the session: no passwords or keys here.
- `TERM` is set with **Terminal type** on the Terminal page.
- With the system OpenSSH engine a value can't contain a double quote, a backslash, `%` or `${`. The built-in engine takes them.
