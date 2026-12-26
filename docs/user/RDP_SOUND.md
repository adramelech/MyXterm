# Sound from the remote computer in RDP tabs

An RDP tab can play what the remote computer plays. It is off until you turn it on for a session.

Tried with one real server so far: Windows 10 (1809), from macOS, a 25-second test tone that arrived complete and
played without a gap by the player's own log. That was before the last changes to the buffer and to error handling. Nobody
has judged by ear yet: neither the sound itself nor how far it lags behind the picture. From Windows 11 it was tried
only on a computer without a sound output, which shows "No sound". Linux as your computer, xrdp and GNOME as the server are
not tested. If something sounds wrong, please open an issue and name the server (Windows version, xrdp, GNOME Remote Desktop).

## Turn it on

1. Right-click the session > **Edit session**.
2. Under **Open in**, tick **Play sound from the remote computer**. Save.
3. Connect again: a tab that is already connected keeps the setting it was opened with, so close it and open the session anew.

It works in MyXterm's own RDP tab. The system app (Windows App, mstsc, Remmina, FreeRDP) has its own sound setting.

## Mute

While a session with sound is connected, the strip above the desktop shows **Sound on · Mute**. A click mutes this tab,
another one brings the sound back. From the keyboard: the tab's menu > **Mute sound**. Muting is for this tab only, stays
when the tab reconnects, and isn't saved.

A tab you are not looking at keeps playing. Mute it if you don't want that.

## If there is no sound

The strip then says **No sound**; the tooltip has the reason. The desktop works either way.

- **The remote computer offers no sound that MyXterm plays.** MyXterm takes uncompressed 16-bit sound at 48, 44.1 or
  22.05 kHz. Compressed formats are left out on purpose: no decoder ever sees data from the server.
- **No sound output was found on this computer.** Plug in or choose an output device; MyXterm tries again while the
  remote computer plays something.
- **Sound stopped after an error in the sound channel.** The server sent something the sound channel can't be read from, or
  MyXterm has a bug there. Reconnect to try again, and please tell us if it comes back.
- **Linux:** MyXterm uses the ALSA library `libasound.so.2`, which most desktops have. If it is missing, install it
  (`libasound2` or `libasound2t64` on Debian and Ubuntu, `alsa-lib` on Fedora and Arch). With PipeWire or PulseAudio, their
  ALSA plugin is needed too (`pipewire-alsa` or `alsa-plugins-pulseaudio`; the names differ). MyXterm brings no copy of
  this library. Nobody has tried sound on a real Linux desktop yet, so it is open whether these plugins work from MyXterm.
- The strip says **Sound on** but you hear nothing: check the volume and the playback device inside the remote desktop. It
  should be called "Remote Audio" on Windows. xrdp needs its sound module (`pipewire-module-xrdp` or
  `pulseaudio-module-xrdp`) on the server.

## What is sent

Only the server's sound comes here. Your microphone is never offered to the remote computer, and no file or device of
yours is shared by this setting: Windows sends sound only to a program that also opens the device channel, so MyXterm
opens it, says that it has no devices, and ignores everything else there. That is also why it works the same on PROD sessions.

Uncompressed stereo sound takes about 1.4 to 1.5 Mbit/s while something plays, and nothing while it is quiet on most
servers.
