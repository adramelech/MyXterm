# One-time codes

If a server asks for a code from an authenticator app when you sign in, MyXterm can fill it in. It needs the built-in SSH
engine and a saved session that has connected once, because a code belongs to one user, one host and that host's key.

Think first: with this, the password and the second factor are on the same computer. Many organisations don't allow it.

## Set it up

1. Edit the session, open **Advanced SSH**, and choose **Set up one-time code…**.
2. Give the setup key in one of three ways:
   - type or paste the key or the `otpauth://` link that the server or its administrator gave you,
   - **QR code from a file…**: a picture (PNG, JPEG, BMP, up to 32 MB) or a screenshot you saved,
   - **QR code from the clipboard**: after a screenshot to the clipboard.
3. **Save setup key**.

The picture is read on this computer and not kept. MyXterm never uses the camera. If a picture shows several QR codes, cut
out the one you mean: MyXterm doesn't guess.

Whoever has the picture can make your codes. Delete the screenshot afterwards. After a picture from the clipboard MyXterm
offers **Empty the clipboard**; it does so only if the picture is still in it. Windows, some Linux desktops and clipboard
programs keep a history of the clipboard: delete the picture there, too.

The key is stored in your system's keychain and can't be shown again. To move it to another computer, set it up there.

## Sign in

When the server asks for the code, press **Send code** on the sign-in card. MyXterm never sends a code by itself, and only
to a host with the key it was set up for. If the host's key changes, set the code up again.

## Codes that count

Most codes change every 30 seconds. Some servers and hardware tokens count instead (HOTP): each code is the next one of a
row. MyXterm knows which kind it is from the link or the QR code (`otpauth://hotp/…` with a counter). A key typed without
its link is always taken as one that goes with the time.

- Each code is used once: MyXterm saves the new count before it sends the code. If the count can't be saved, no code is sent.
- If you use the same key in a second app too, the counts drift apart. Servers accept a few codes ahead; if yours no longer
  does, its administrator sets the count anew, and you set up the code again.
- Don't sign in with the same counting code from two MyXterm programs at the same moment.

## Not there

Exporting keys, showing a code to type it elsewhere, and codes for the OpenSSH engine.
