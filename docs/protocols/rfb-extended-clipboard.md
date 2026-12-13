# RFB Extended Clipboard: MyXterm's notes

Source: the RFB protocol community specification, `rfbproto.rst`, section "Extended Clipboard Pseudo-encoding",
<https://github.com/rfbproto/rfbproto> (read 2026-12-13). The document carries no license notice, so nothing of its
text is copied here: these are MyXterm's own notes, in our words, on what the VNC tab relies on (PROTO-004,
ADR-0014 point 16). Where the specification is silent or loose, the point is marked **interpretation**.

Code: `crates/rfb/src/update.rs` (parsing), `crates/rfb/src/messages.rs` (encoders),
`engines/vnc-engine/src/main.rs` (what is sent when), `crates/vnc/src/clipboard.rs` (text cleaning, choice of wire).
Tests: `crates/rfb/tests/ext_clipboard.rs`, `engines/vnc-engine/tests/engine.rs` (scripted servers).

## What we rely on

- **Pseudo-encoding** `0xC0A1E5CE` (as an S32: -1063131698). The client lists it in SetEncodings to say it
  understands extended cut text. MyXterm lists it last, and only when the clipboard setting is on.
- **Framing.** Once the pseudo-encoding is in use, the length field of ServerCutText (type 3) and ClientCutText
  (type 6) is read as an S32. Zero or positive: classic text of that many bytes, ISO 8859-1. Negative: an extended
  message, and the absolute value counts every byte that follows the length, the 4-byte flags included.
- **Flags** (U32). Formats in the low bits: 0 text, 1 rtf, 2 html, 3 dib, 4 files (reserved); 5 to 15 reserved for
  more formats; 16 to 23 reserved. Actions in the high bits: 24 caps, 25 request, 26 peek, 27 notify, 28 provide;
  29 to 31 reserved.
- **Caps.** The flags, then one U32 per format bit set (bits 0 to 15): the largest amount of that format the sender
  takes without having asked for it. The server must send its caps in reply to every SetEncodings that lists the
  pseudo-encoding.
- **Client caps are optional.** Without them a server assumes a default set (text, rtf and html; request, notify and
  provide; text up to 20 MiB unasked, nothing of the other formats). Implementations differ (some add dib, some use
  10 MiB for text and 2 MiB for rtf and html), and some ignore the client's caps and sizes altogether. The
  specification recommends a size of 0, so that every change arrives as a notify.
- **One action at a time.** Unless the caps bit is set, exactly one action bit may be set.
- **Request** carries no data: the recipient is expected to answer with a provide of the formats in the flags.
- **Peek** carries no data: the recipient is expected to answer with a notify.
- **Notify** carries no data: its format bits say what the sender's clipboard holds now. Sent on a change, or as the
  answer to a peek.
- **Provide**: after the flags, one zlib stream. Inflated, it holds for each format bit set a U32 size and then that
  many bytes of the format.
- **Text** is UTF-8 with CR LF line ends, and a NUL follows it that the size does **not** count. (dib is a version 5
  bitmap without its file header; MyXterm never reads it.)

## Interpretations

- **Order of the caps sizes and of the provided formats.** The specification does not spell it out. MyXterm takes
  ascending bit order, so text (bit 0) is always first: its size is the first U32 of caps, and its data is the first
  thing in a provide's stream.
- **The NUL after the text.** We send the size without the NUL and the NUL after the text, as the specification
  says. Some implementations may count the NUL in the size. On receipt MyXterm accepts both: it takes
  exactly the declared number of bytes, cuts the text at its first NUL when there is one (so a NUL counted in the
  size is dropped), and never reads past the declared size (so a NUL outside it is never needed). A text with no NUL
  at all is accepted too. Both forms are tested.
- **Classic text after extended mode.** The specification does not say whether classic ServerCutText may still come
  once the extended form is in use. Positive lengths stay defined, so MyXterm accepts both, in any order.
- **Fresh stream per provide.** Each provide holds "one zlib stream"; MyXterm reads each as a stream of its own, with a
  reset decompressor that cannot refer back into an earlier message.
- **Before the server's caps.** The specification requires the server to send caps; it does not forbid a client from
  sending extended messages before them. MyXterm sends none (no caps of its own, no request, notify or provide) until
  the server's first caps have arrived, and goes on with classic text when they never do. It still reads extended
  messages that come before them.
- **Several caps.** The server sends caps once per SetEncodings that lists the pseudo-encoding; MyXterm sends
  SetEncodings once. If more caps arrive anyway, the first counts and later ones are read and ignored.

## Our own choices (deliberately stricter than the specification)

- **Our caps** are always sent, once, after the server's first caps: the text format only; the actions caps,
  request, notify and provide (no peek); text size 0. Sending them is optional; we send them to state the size 0 and
  to drop rtf and html from the server's default assumption.
- **No answer to peek.** A peek asks the client to describe its clipboard without the user doing anything; MyXterm
  sends nothing by itself, so a peek is read and ignored.
- **Requests are answered only within an offer.** After the user pasted on a server that takes the text only by
  notify, MyXterm keeps that text for 10 s and answers one request with a provide. Any other request is read and
  ignored; at 10 s a notify with no formats withdraws the offer.
- **Limits.** A whole extended message over 16 MiB (plus the flags) ends the session. A provide over 1 MiB compressed,
  or declaring more than 1 MiB of text, is drained without inflating and reported as too large. Only the declared
  size of text is ever inflated; rtf, html, dib and files after it are drained compressed. The checksum at the end of
  the stream is not verified (the text is taken once its declared size is out; the transport's integrity is what
  is relied on).
- **Unsolicited provides** (servers that ignore our size 0) are read like any other, under the same limits, and
  reach the local clipboard only under the tab's usual rules.
- **What the server's caps must have.** Nothing extended is sent to a server whose caps lack the text format. Text
  goes by provide only if the caps have provide and a text size at least the text's wire size (CR LF line ends and
  the NUL); by notify only if they have both notify and provide (the notify path ends in a provide); otherwise
  classic. A request goes only if the caps have request, and only after a notify with text and no clipboard news
  since, one at a time.

## Corrections to an earlier, from-memory draft

The design of this feature was drafted before the specification was read. Checked against it:

1. **NUL and size.** The draft had the NUL counted in the text's size. The specification says it is not. Applied:
   outgoing size excludes the NUL; incoming accepts both forms (see Interpretations).
2. **Order of caps sizes and provided formats.** The draft stated ascending bit order as a fact; the specification
   does not say it. Kept, marked as our interpretation.
3. **Extended messages before caps.** The draft had the client forbidden from sending extended messages before the
   server's caps. The specification only obliges the server to send caps; MyXterm's wait is our own choice. Kept.
4. **Client caps.** The specification makes them optional (with a default the server assumes). MyXterm still sends
   them, to state text size 0 and to drop rtf and html from that default.
5. **Classic text beside extended.** The draft took it as given; the specification is silent. Kept, marked as our
   interpretation.

## Known residuals

- A server that ignores our caps may push a large text unasked; compressed beyond 16 MiB it ends the session (text
  compresses well, so this needs a very large clipboard).
- A copied image on a server without the extended clipboard sends nothing at all, so MyXterm cannot tell the remote's
  clipboard changed; the next paste of text the remote had copied earlier sends only the key.
