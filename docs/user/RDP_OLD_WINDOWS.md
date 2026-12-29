# Remote Desktop to old Windows servers

A Remote Desktop tab needs TLS 1.2 or newer. Windows Server 2016 and later, Windows 10 and 11 have it with current ciphers.

**Windows Server 2012 R2 and Windows 8.1** have TLS 1.2, but with the certificate Windows makes for Remote Desktop only
older ciphers. MyXterm offers one of them, `TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256`, as its last choice: a server that has
a better one takes that. The certificate is checked as everywhere.

**Windows Server 2008 R2 and Windows 7** (Service Pack 1) have TLS 1.2 in Remote Desktop only with Microsoft's update
**KB3080079**. Without it MyXterm can't open them in a tab.

Tried with Windows Server 2022 that was given the cipher list of Windows Server 2012 R2, not with a real 2012 R2 or
2008 R2. If yours doesn't work, please open an issue with the text under **Details** on the tab's card.

## "The server closed the connection during the TLS handshake"

The server has no TLS version or cipher in common with MyXterm. No password was sent. Either

- install the update above (2008 R2, Windows 7),
- look whether a policy ("SSL Cipher Suite Order") or a hardening script switched off the cipher above, or
- press **Open in system client**: your system's own program connects then, by its own rules.

Microsoft no longer mends these systems for everybody. Reach them through a VPN or an SSH session, not from the open internet.
