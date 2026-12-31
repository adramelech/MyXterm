# What a real mosh-server sends and accepts (observed)

Date: 2026-12-31. Measured for `crates/mosh` (ADR-0022). The code cites this file ("W 4" is its section 4) and no other description.

## 1. How it was observed
- Servers: **mosh 1.4.0** (Debian 13, package 1.4.0-1+b2) and **mosh 1.3.2** (Ubuntu 20.04, package 1.3.2-2.1build3), both x86-64, run as closed programs in containers on their own loopback.
  Client side: our own Python probe, and the packaged `mosh-client` 1.4.0 as a closed program behind a recording relay. Delay and loss were made by that relay.
- No source, message definition, debug package or protocol dissector of Mosh was opened. The probe has no schema: it splits a message into (number, wire type, value), which protocol buffers show by themselves.
  Only the nonce was guessed beforehand (public descriptions). The tag of the first packet proved it.
- Protocol buffers carry no names. **The words used for the numbers below are ours**, chosen from what each number does.
- Every row holds for both versions unless it says otherwise. "Capture X" is a session in section 9.
- **Not verified:** other versions (1.2.x), other systems on the server side (macOS, BSD, ARM), a real network, real programs such as vim, tmux or htop. Screen traffic came from shells, `cat` and a random generator.

## 2. Datagram
| Fact | Observed |
|---|---|
| Layout | 8 bytes in clear, then AES-128-OCB3 output, its last 16 bytes the tag. Big-endian |
| Clear bytes | highest bit 0 = to the server, 1 = to the client; other 63 bits = sequence number, from 0, one more per datagram, each direction for itself |
| Nonce | 12 bytes: 4 zero bytes, then the 8 clear bytes. No associated data |
| Key | the 22 characters of `MOSH CONNECT`, base64 without `==`. In 80 keys the last character was always A, Q, g or w: the 4 spare bits are zero |
| Plaintext | 2 bytes timestamp, 2 bytes timestamp reply, 8 bytes instruction id, 2 bytes fragment number (highest bit = last fragment), then a piece |
| Smallest and largest seen from the server | 60 bytes; 1,252 bytes over IPv4 (IP packet 1,280), 1,216 over IPv6 |
| Largest the server reads from us | 2,017 bytes were read, 2,018 were not |
| Wrong tag, or our packet with the server's direction bit | no answer, the session goes on |
| First packet with sequence number 5 | accepted |

**Timestamps.** Milliseconds, 16 bits. The reply is the received value plus the time the server held it, modulo 65,536: sent 0, 1, 65533, 65534 came back as 8, 10, 5, 6, about 8 ms later; with 58 ms of waiting, 1000 came back as 1058.
"None" is 65535. A real 65535 from us is treated as "none": the reply was 65535. So we never send 65535 as a time. Each received timestamp is answered at most once; the next packet carries "none".
To a client that never returns timestamps, new screens came 250 ms apart. With replies, a screen that changes all the time came 50 times a second at 0 ms and 10 times a second at 200 ms round trip.

**Order.** An exact copy of an older datagram: no answer, no effect. A number that is lower than the newest but was never used: its content is still read. The server's target address moves only with a new highest number:
an authentic packet with a higher number from another port moved the session there at once; a lower number from the old port didn't move it back.

## 3. Fragments and compression
- Ids start at 1 for the original's client and server; each instruction has a new id, also when the same content is sent again. The server accepts 0 as the first id.
- The server cuts at 1,214 bytes of piece over IPv4. All pieces of one id carry consecutive numbers from 0.
- It accepts pieces in any order and a repeated piece. As soon as a newer id arrives, the unfinished older one is lost.
- The joined pieces are one zlib stream (starts `78 9c` from the server), complete for each instruction. The server accepts stored blocks, a sync flush in the middle, fixed codes, level 1 and a small window.

## 4. The instruction
| Number | Type | Our word | Observed |
|---|---|---|---|
| 1 | varint | version | always 2. **1 or 3 from us ended the server** |
| 2 | varint | from | state the diff starts from |
| 3 | varint | to | state after the diff; 2^64-1 = the end of the session |
| 4 | varint | ack | newest state received from the other side |
| 5 | varint | drop before | the sender will not start from an older state than this any more |
| 6 | bytes | diff | may be empty |
| 7 | bytes | padding | 0 to 16 random bytes; may be missing or longer (300 accepted); unknown number 99 is ignored |

**State 0** is the start on both sides: for our input, nothing typed; for the screen, **80 x 24, blank, cursor at the top left, default pen, cursor shown, all other modes off.** No size is announced for it: with a window of 80 x 24 the first screen message has no size (81 x 24 has one).
The server says nothing before our first packet. An instruction 0 to 0 without a diff is answered, but starts nothing visible.

**Numbers.** Each side's states go up by one per change. The server also makes a new state with an empty diff for a heartbeat, and so does the original client (also for a bare ack).
A bare ack from us may instead repeat our newest number (`from` = `to` = newest, empty diff): accepted, and it uses up no state.
If a sent state isn't confirmed and nothing changed, the server sends **the same number again** (new sequence number, new id). If the screen changed meanwhile, the next state has a new number and usually starts from the last confirmed state again.

**Which `from` the server uses.** Without loss: one of the last two or three states, also one that isn't confirmed yet. So `from` can be a state that never reached us. Then its instruction can't be used; after a wait of its own the server goes back to the state in our last ack that arrived.
**Our side:** the server accepts a state built from an older confirmed one. When state n+1 with `a` was lost and n+2 is built from n with only `b`, only `b` is typed. Built from n with the longer text while n+1 did arrive: nothing is typed twice. The same number again with other content: ignored. Unknown `from`: ignored. An ack for a state never sent: no harm.
**A state is confirmed once.** The same number again brings no answer, so when the server's packet with the confirmation was lost it stays lost until the server says something else (3 s at most). A new number is confirmed after 54 to 101 ms also if it holds nothing new. (`t_again.py`, 1.4.0 and 1.3.2 alike.)

## 5. Our diff (keys and sizes)
Repeated field 1, in the order of typing. Inside one item:
| Inner field | Content |
|---|---|
| 2 | keys: a message with the bytes in field 4 |
| 3 | new size: a message with columns in 5 and rows in 6 |
- Several keys and sizes in one diff are handled in order. Keys are bytes as typed; `c3 a9 ff 00` arrived unchanged. An unknown inner field, an unknown outer field and empty keys are ignored.
- **A size with only one of its numbers, or 0 x 0, ended the server.** 1 x 1, 500 x 200 and 1,000 x 500 were accepted.
- **Arrow keys: the client always sends `ESC O A` to `ESC O D`.** The server turns them into `ESC [ A` to `ESC [ D` unless the program asked for application mode. `ESC [ A` from us is passed on unchanged even in application mode, so it would be wrong there.
  Only A, B, C and D are changed. `ESC O H`, `F`, `P` to `S`, `M`, `j` and the like pass unchanged in both modes; so do `ESC [ H`, `ESC [ 1 ; 5 A`, bracketed paste marks and mouse reports.
  **The client is never told about application mode** (6.3), so it can't choose by itself.

## 6. The server's diff (the screen)
Repeated field 1. Inside one item:
| Inner field | Content |
|---|---|
| 2 | terminal bytes, in field 4 |
| 3 | new size: columns in 5, rows in 6 |
| 7 | echo ack: a state number of **ours**, in field 8 |
Order in one message as seen: echo ack or size first, then at most one item with bytes. No message ended inside an escape sequence or a UTF-8 character.

### 6.1 Echo ack
The number of our newest state whose input the program has had for 50 ms. It came 50 to 59 ms after the ack of the same state, also for a state that held only a size, and also when the program printed nothing.

### 6.2 New size
A changed size gives a message with the size item and then a **complete repaint**: `ESC [ r`, `ESC [ 0 m`, `ESC [ H`, `ESC [ 2 J`, every row, then the cursor, pen and every mode. Nothing of the old picture is needed, except the title, which isn't repeated.
The server doesn't reflow. Rows and columns are cut at the right and at the bottom, also when the cursor is below; what was cut is gone when the window grows again. No change of size: no size item, no repaint.

### 6.3 What the bytes hold
The complete list. In 336 runs with random traffic (section 7) nothing else came:
| Sequence | Use |
|---|---|
| `ESC [ row ; col H`, CR, LF, BS | moving. LF alone keeps the column; LF at the bottom margin scrolls |
| `ESC [ K`, `ESC [ n X`, `ESC [ 2 J` | erase to the end of the row, n cells, everything (only in a repaint). Erased cells take the pen's background |
| `ESC [ ... m` | 1.4.0: always starts with 0 and is complete, for example `0;1;38;5;196;48;5;21`. Attributes 1, 3, 4, 5, 7, 8; colours 30 to 37, 40 to 47, `38;5;n`, `48;5;n`, `38;2;r;g;b`, `48;2;r;g;b`. 1.3.2 writes `ESC [ 0 m` and the colours as separate sequences |
| `ESC [ top ; bottom r`, `ESC [ r` | margins, only as a pair around line feeds that scroll. **No message left margins set** |
| `ESC [ ? n h` and `l` | 5 (reverse screen), 9, 1000, 1001, 1002, 1003 (mouse), 1004 (focus), 1005, 1006, 1015 (mouse format), 25 (cursor), 2004 (bracketed paste). Switching the mouse off sends four sequences at once |
| `ESC ] 0 ; ...`, `1 ;`, `2 ;` with BEL | title; 0 when icon and window title are equal |
| BEL | at the start of the bytes |
| `ESC ] 52 ; c ; ...` with BEL | clipboard, **1.4.0 only**, and only the target `c`. Also a question (`?`) is passed on: a client must not answer it |

**What a diff leans on.** Cells, cursor position, **pen**, modes and title of state `from`. After `ESC [ 0;31 m red` the next diff is just `more`. Wrapping also matters: after a full row the cursor waits at the last column, and the next character goes to the next row.
**What it doesn't lean on:** margins, tab stops, character sets (line drawing arrives as Unicode), saved cursor, insert mode, palette, cursor shape. None of these is ever sent.

**Not passed on at all:** the alternate screen (47, 1047, 1049: the program's picture is drawn over the old one, and **leaving it doesn't bring the old one back**), application cursor keys and keypad, wrap mode, cursor shape and blinking, links (OSC 8: the text comes, the address doesn't), palette, OSC 7, 9, 133, 777, DCS, kitty keyboard, modifyOtherKeys, 2026, 2027,
faint, crossed out, overline, double and curly underline, underline colour. 1.3.2 also mangles true colour: `38;2;1;2;3` became bold and italic.
The server answers DA, secondary DA, cursor position and status by itself; nothing of them reaches us. The program got no answer to size, colour, `XTVERSION` and kitty questions.

**Said again.** BEL and the clipboard belong to a difference: as long as a state isn't confirmed, each new instruction from the same `from` holds them again. A client must act on them once.

### 6.4 Wide and combining characters
The server takes the width from its system (`wcwidth`); characters without a width there count as 0. Asked for 60,288 characters: the two hosts disagree with each other on 910 (newer Unicode, some symbols). So no fixed table in a client is right for every host.
- A wide character fills two cells. The second takes only the background, not underline or reverse. If the first half is overwritten, the second is a blank with that background.
- **A wide character can stand alone in the last column.** This happens when a window is made narrower through one, or when a program switched wrapping off. The server then writes it there, followed by CR LF. A terminal that wraps it to the next row, as usual ones do, is one row too low for the rest of the repaint. A wide character that a program wrapped normally comes after an explicit CR LF, or after a row that is really full.
- A row that the program filled and went on from is continued by a real wrap, in diffs and in a repaint: the server jumps to its last character, writes it again and then the next one. So a client can tell such rows from rows that only happen to be full.
- If a program overwrites only the *second* half, the server keeps the old character and sends nothing.
- A combining character without a base stands on a no-break space (`c2 a0`). Bytes that aren't UTF-8 arrive as U+FFFD.

## 7. Do cells, cursor, pen, modes and title really make up a state?
Test: a screen of 130 lines of Python that knows only the list in 6.3 and the rules in 6.4 follows a session with random traffic (text, wide characters, colours, margins, scrolling, modes, alternate screen, new sizes). It keeps copies of older states and puts one back when `from` isn't the newest. At the end the window gets one more row; the complete repaint that follows is
compared with our picture: cells, cursor, pen, modes.
| Loss each way | One way | Copies kept | Runs equal | Steps | Put back | `from` never arrived | `from` dropped by us |
|---|---|---|---|---|---|---|---|
| 0 % | 0 ms | 8 | 48 of 48 | 7,460 | 2,427 | 0 | 0 |
| 10 % | 20 ms | 8 | 48 of 48 | 5,024 | 1,949 | 913 | 8 |
| 30 % | 50 ms | 8 | 48 of 48 | 1,617 | 782 | 415 | 0 |
| 30 % | 200 ms | 8 | 48 of 48 | 616 | 298 | 80 | 0 |
| 50 % | 100 ms | 8 | 48 of 48 | 683 | 366 | 143 | 0 |
| 30 % | 100 ms | 64 | 48 of 48 | 968 | 490 | 176 | 0 |
| 30 % | 200 ms | 3 | 48 of 48 | 560 | 252 | 99 | 41 |

Each line: 24 seeds on 1.4.0 and 24 on 1.3.2. The one-way time varies by half of itself, so packets also overtook each other. No unknown sequence in any run. Distance from the newest state to `from`, counted in states we held: at most 2 without loss; with loss up to 7, and 94 % or more of the steps had 3 or less.
- **An earlier version of the test screen failed in several runs, also without loss.** It wrapped wide characters and treated their second half as terminals usually do. The two rules in 6.4 were the whole difference.
- Titles, bells and the clipboard were not part of the comparison, because a repaint doesn't repeat them.

## 8. Timing, silence, start, end
| Question | Observed |
|---|---|
| Ack of our keys | with the program's output, about 8 ms after them on loopback; without output 58 to 59 ms |
| First screens | 250 ms apart until the server knows the round trip |
| Resending, never acknowledged | after 1.1 s, then every 250 ms; after about 10 s without a packet from us only new states are sent |
| Heartbeat | 3.0 s after its last packet, as a new state with an empty diff. Acknowledged at once or only every 10 s: no complaint, the beat stays 3 s |
| Client silent | **the server stops sending about 40 s after our last packet**, also when the screen changes. Our next packet starts it again, from the last state we confirmed. A session silent for 75 s went on normally |
| Original client, nothing comes back | a key again every 20 ms until 10 s after the last packet from the server, then every 3 s; new source ports after about 10, 25 and 37 s; its own notice was there at 6 s |
| Idle, original on both sides | one packet each way in 3 s: the server's beat and the client's ack about 45 ms later. The client sends no beat of its own while the server lives |
| End by the program | `to` = 2^64-1 with the last output. Confirmed by `ack` = 2^64-1: the server is gone. Not confirmed: 16 times, every 250 ms, then gone after 4 s |
| End by the client | `to` = 2^64-1. The server answers once with `ack` = 2^64-1, the shell gets a hangup, the port closes. Keys in that last diff still reach the program |
| Nobody ever calls | the server ends after 60 s. `MOSH_SERVER_NETWORK_TMOUT` makes this shorter (5 s) but not longer (100 s) |
| `MOSH_SERVER_NETWORK_TMOUT` = 5 in a running session | gone 4.7 s after our last packet |

**Starting.** Without a terminal: `MOSH CONNECT port key` on stdout, one line, LF; the rest, with `[mosh-server detached, pid = n]`, on stderr; exit code 0 after about 40 ms. With a terminal the same with CR LF and blank lines before it. A terminal isn't needed.
- Without a UTF-8 locale: exit code 1, no key line, the reason on stderr. `-l LANG=C.UTF-8` works on both hosts; `en_US.UTF-8` doesn't exist on either.
- The program isn't there: exit code 127. The port is taken: exit code 1. A range takes the next free port.
- `-s` without `SSH_CONNECTION`: a warning, then any address. `TERM` is `xterm-256color` with `-c 256`, else `xterm`. The shell is a login shell. The key isn't in its environment.
- The start line in `crates/mosh/src/start.rs` works as a command line of sh, bash, fish, tcsh and zsh (fish, tcsh and zsh on 1.4.0 only).

## 9. Vectors
Whole datagrams as they were on the wire. In the code blocks each line is one datagram, in the order of the table; `S` = sent to the server, `C` = sent to the client.
mosh-server made these keys for these sessions only; the sessions are over and held no real text. `\x1b` is ESC; long texts are shortened in the table, never in the hex.
A test opens each line with the key, checks the tag, joins fragments, inflates, and compares with the table. The other direction can't be compared byte for byte (padding, compression); there the tag and the numbers count.

### Capture shell-new
Server 1.4.0, client 1.4.0 (the original). Start, echo hi, new size, one heartbeat, exit in the shell.

key `clzKVCcEkcCR0OkdFRhVOA`

| ms | to | seq | timestamp, reply | meaning |
|---|---|---|---|---|
| 14 | server | 0 | 9345, none | from 0 to 1, ack 0, drop before 0; size 80 x 12 |
| 19 | client | 0 | 9348, 9345 | from 0 to 1, ack 1, drop before 0; size 80 x 12, bytes `\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[?25l\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[...` (155 bytes) |
| 120 | server | 1 | 9453, 9448 | from 1 to 2, ack 1, drop before 1; no diff |
| 120 | client | 1 | 9453, 9453 | from 1 to 2, ack 2, drop before 1; echo ack 1, bytes `\x1b[?25l\x0a$ \x1b[?25h\x1b[?2004h` |
| 220 | server | 2 | 9553, 9553 | from 2 to 3, ack 2, drop before 2; no diff |
| 1204 | server | 3 | 10537, none | from 2 to 4, ack 2, drop before 2; keys `echo hi\x0d` |
| 1212 | client | 2 | 10545, 10545 | from 2 to 3, ack 4, drop before 2; bytes `echo hi\x1b[?25l\x0d\x0ahi\x0d\x0a$ \x1b[?25h` |
| 1262 | client | 3 | 10595, none | from 2 to 4, ack 4, drop before 2; echo ack 4, bytes `echo hi\x1b[?25l\x0d\x0ahi\x0d\x0a$ \x1b[?25h` |
| 1312 | server | 4 | 10646, 10646 | from 4 to 5, ack 4, drop before 4; no diff |
| 2205 | server | 5 | 11538, none | from 4 to 6, ack 4, drop before 4; size 90 x 10, size 90 x 10 |
| 2213 | client | 4 | 11546, 11546 | from 4 to 5, ack 6, drop before 4; size 90 x 10, bytes `\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[?25l\x1b[K\x0a$ echo hi\x1b[K\x0d\x0ahi\x1b[K\x0d\x0a$ \x1b[K\x0d\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a...` (163 bytes) |
| 2263 | client | 5 | 11596, none | from 5 to 6, ack 6, drop before 4; echo ack 6 |
| 2313 | server | 6 | 11646, 11645 | from 6 to 7, ack 6, drop before 6; no diff |
| 5265 | client | 6 | 14599, none | from 6 to 7, ack 7, drop before 6; no diff |
| 5313 | server | 7 | 14646, 14646 | from 7 to 8, ack 7, drop before 7; no diff |
| 6510 | server | 8 | 15843, none | from 7 to 9, ack 7, drop before 7; keys `exit\x0d` |
| 6510 | client | 7 | 15843, 15843 | from 7 to END, ack 9, drop before 7; bytes `exit\x1b[?25l\x0d\x0aexit\x0d\x0a\x1b[?25h\x1b[?2004l` |
| 6530 | server | 9 | 15863, 15862 | from 9 to 10, ack END, drop before 9; no diff |

```text
S 0000000000000000edb49966cb47ea6c4d65d99c3bab649e0e95fe5754f6ba76172ee9d9af78a53ef1aec9f153a2a5d4a5b3b85c988bbda39d9c16842c14104a475ced4c5ce6b6581bf262e3b9dd1a1a53c3
C 800000000000000083fc586c6b70e37525ba897dfa4c14e4cba19f89801bf36ebb7f2f3e00a78b3b45a9007c51354bfca87ce73505c2c6514afc3d5a6ad4a22daae44488c70ce4cc18ba52b9804bbb8e7a6d6233285415873d998fe52cbd79c1b129efe87af4805444e819cee183f717e62b92433fe1afe10ff119be3058edaa3162d9b3dd4af05051f352b6a2621561e39c24da4fcb2009f9
S 00000000000000013cc4383524cd9306640c003bbdbd9af1089dca39d417717a46e59461088ecda61bb661e521cc2f33cf426054fc6d6e33ab46c71c5565f4
C 80000000000000013cb62af7369405f92dfcfe0cbc4eeb972d26a44184072a242d974a57b41d7f90d3d6a9a63afd5ec3bd4e167bdb4861ad2872b4efce5c938b2289eb4668d00594dbf67ef5463b3ddc8bd3c71b90892aa81c3551293f6516cc4b
S 0000000000000002940d281f846b2c6180b4ffbe55371ab01d2b19c69985f31949cb752ca9cc465b0da3c45a87c86747f4c62edf90623c6ac853c652ec4b4316241527
S 0000000000000003146c83e89c597757738f973aaebe4a5722e2ff8eecf7fca95d6f6ed440ebabd401d580fb80d71c9f5941731b4e2a3817edadc75c8e7973bf7355ba78b97d66b1fa61e235f1f6a47b9574f51fdb54265d42
C 8000000000000002c932accffda95adfa1b6f55238d5bb342c06a4bc4c5593c209d179e900572fcd49d7d66497e4698c47e2c4772621f4b1ae835a9d6b99cb48dd578ca1ed34b18b2434a96c2cd09130b5c33f38002eb069958eacfdac4745a04ec1fc8de87b65a862
C 8000000000000003b2077ff6281e4697cc9fb1a89961775873e49d11c1f7d2c4ed7fe1aacffeced45fa3732e4fbeccee85bae48e9e31729b31511e29e275fe7dd851600ad32cb511e1b4788142f6101215a1ae45ae1da9d68293fc57a11238c65babceb0c18b3e56db2b0e
S 0000000000000004ef8cd73a1d0dd6bcd019305a228a125745d74454c28c4394a23e55c5e7fac6293e74f20a7712b9ce83a1693d41ed5f3de298a7784fbc25069d20cf91e7b3f23e46958e13
S 000000000000000576b4d158e52a3c56fbae116a6b5e6ce8e4d8d4749be56bc091defdd314ad04a20dd66fdf03ab35b1757da86d8933f6706a355efa0e39becd170721f5f86eb8a48e7d4c
C 8000000000000004394ddf0964b9749b51638ea0191f22d5cac741d1c57db38a52e15f8c249c873e71da23b760c2417c96001c2568a2aa71a67382dd22d95d2e9f560557fd0c9c9befe274a057502099683667af007d509aa90b2707e326aeaf398c4f344de29d01281b2317b42eeb8dbf91de8d03f118356ebedf49f6701fbfc27d58a70d5c595dd9e060f512cf3188dacf4ef23c77c39b9acaedc0ad942fef0b363c1eda09ad316928a8cb82e216e31548
C 8000000000000005a905956cec8e63035f82ad04b46c8837fbe33baa121f0ae8a47001ab5c3f0c8bd7450bfa6c7dbc8b990cb512eaec2df237cdfe6f6e33b1da5edcfc2da63198
S 0000000000000006558d0cce0dbfe08c741551248d04c3c0876539ba3a03125c2ac45487e2e913052182c960d4c93d491f290da491af0b6c5c3298a164a2d080811781f4a818951ed02e7b94
C 800000000000000642240bb5d8b26082255ad051d8d463864fffd44eea30d7e0b55345e871ba3cc453f0224b60628512c0d3a02f2ae98ccc6a5cfffde703
S 0000000000000007df9ab0c1726bed1bfb7b79176e1eaa96e3630466b1a5d1b53e350b07876ae579f765c846d75e0efd928d3fff98f19bd8e86f0e7bd79e0a3d0abccaab09
S 0000000000000008ddf464fd5b01ff36f79d74c4bf4105aa00e145aa19ce56c2701f266780a555f4a05a6a2a0aac9e51cbc674a5764dd3bf5f408bcf0c035e6da851ef9ca010a95e90
C 8000000000000007d988a1a68f45ab01be6e71ada9a07f3c7b2535b83c25ce0e27f4b03ec80d6356784395fbdb2960518a780b19697c7842e4fb86bc0c9367c6a11c8ee5eb08d452da6a3670f429c019e1d11efb9576806f53fbfb756ee34bc548ec8e
S 000000000000000953e93877c367f6fd9c63ef09e118832eb1b856e477ab538774a1a506bdc19d106ba605cfdbe7f34051baaffe927fcc94a931216eb49f908bd7df151768b41b3a1c58
```

### Capture client-ends-new
Server 1.4.0, client 1.4.0 (the original). Start, the client says the session is over.

key `pJLuqGs+xsAS78HJEKy77w`

| ms | to | seq | timestamp, reply | meaning |
|---|---|---|---|---|
| 9 | server | 0 | 15902, none | from 0 to 1, ack 0, drop before 0; size 40 x 6 |
| 13 | client | 0 | 15903, 15902 | from 0 to 1, ack 1, drop before 0; size 40 x 6, bytes `\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[?25l\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x1b[1;1H\x1b[?25h\x1b[0m\x1b[?2004l\x1b[?1003l\x1b[?1002l\...` (131 bytes) |
| 114 | server | 1 | 16007, 16003 | from 1 to 2, ack 1, drop before 1; no diff |
| 114 | client | 1 | 16007, 16007 | from 1 to 2, ack 2, drop before 1; echo ack 1, bytes `\x0a` |
| 214 | server | 2 | 16108, 16107 | from 2 to 3, ack 2, drop before 2; no diff |
| 1003 | server | 3 | 16897, none | from 2 to END, ack 2, drop before 2; no diff |
| 1003 | client | 2 | 16897, 16897 | from 2 to 3, ack END, drop before 2; no diff |

```text
S 00000000000000007ee37a63ef3fa315cb83b3e4dc128fad0388761ba1693ea163629f58cc928ffd35fe2d16c76e5e3fed5368eb92f427ca0447f8ccf6880011a1ee65241af60b0a72
C 8000000000000000c9dbd4a56102fff33078859b1aff224023bc7297a32add6f9ff2e01b7edb77a465c1b9536b28fbd1c4fea98c8811b8fc44b34e25b2eba8cf7d2809b6567e9f7599f219578e149a3e8774480d3880d98b7c8e0ad5f196ae7f09cde64dbf3b0b642b1317ab93d0336e9b1b8d30848a23b74115d438e7f0c13778fe10924ec69ce0ed3fc21d7be02b2bf0d43d5615b1d157764c3752d78c3e5f2fd5
S 00000000000000018367b30a71a50bd3c92a2ee654b0d5bd2100417f77ed662aa6bef7849e496476395c723ed92372c965094636722a489e39d47b06b016317421f489f0
C 800000000000000101668e179e43e5b6a4d84e6b6cb4ae956aa62bc5f7264208cc0824811f5a50b3f301f65ee9840c3a4121fe4b0e9aededccb82fdb9f8c70eb2537bd0617dd0059fb82da346eaa547bc45fea12b1a4
S 0000000000000002eaea9126a92a5fe5d96db401df54b5ae2b91cf29087a22485b80c772dd19eb8129a72da758e1a5dd69763651996dbd2c2ca547eb63
S 000000000000000374414c151bd44fbc804f3673753624e237a730b2923aaf06712deeb0e1b42cab8b5cffb14a7893a995254a559d2ac0a2015138eca313b0c3000f08
C 80000000000000023489ab60582de41e26d9f95146e2114dc68db0f1e303ea839959eed0e3f1357e852e4f58ca8d98e030565a3dc8f355af9c197d43bd7707d68e7f02a94b1556a00966
```

### Capture shell-old
Server 1.3.2, client 1.4.0 (the original). Start, echo hi, new size, one heartbeat, exit in the shell (its first seven datagrams).

key `E0tMw+Rj/Nbq3hNFWGpjPg`

| ms | to | seq | timestamp, reply | meaning |
|---|---|---|---|---|
| 7 | server | 0 | 16911, none | from 0 to 1, ack 0, drop before 0; size 80 x 12 |
| 11 | client | 0 | 16912, 16911 | from 0 to 1, ack 1, drop before 0; size 80 x 12, bytes `\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[?25l\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[...` (155 bytes) |
| 111 | server | 1 | 17016, 17012 | from 1 to 2, ack 1, drop before 1; no diff |
| 111 | client | 1 | 17016, 17016 | from 1 to 2, ack 2, drop before 1; echo ack 1, bytes `\x1b[?25l\x0a$ \x1b[?25h` |
| 211 | server | 2 | 17117, 17117 | from 2 to 3, ack 2, drop before 2; no diff |
| 1204 | server | 3 | 18109, none | from 2 to 4, ack 2, drop before 2; keys `echo hi\x0d` |
| 1212 | client | 2 | 18117, 18117 | from 2 to 3, ack 4, drop before 2; bytes `echo hi\x1b[?25l\x0d\x0ahi\x0d\x0a$ \x1b[?25h` |

```text
S 0000000000000000da9d16b241a0c83c56f3572cebf94ff800c19cc8dd215f6d258bb270557e831ffb1a8c84cd02855ea183a699481383a766b3dcd065a27960f98374a5b241e3fe288b84937526
C 8000000000000000c1f66b26d840c0a56a88529dc3565f45420987e6bc222ffa238d1fdc1ce8d54fa0788e524708039615e358d6b27802dc0f34eabd942ed710b9eb198785cee12c692d2ed872e4d54630df995a49587d41ef63f8f059362ed840600ca6a9ab8d009a47b3a44edf477ee9f7bed1bf997ee166d1feccedfe336a9ddcf9ef39cb5ccabeb65b2d2a503198fda46ac3
S 00000000000000011e25588d368090632ad3e32e4ba485c02d7bf7b1ff74b0e671657ace9955a928c5140fdc5a703de1e93a0e43503c65d77606d0a9e4
C 8000000000000001301eb9e1d583944595d2142ccb390af72ca7c0b4a8d5eb01b3a8a7b40cd61abc4087a64d6258fe003e43bc1d408a60e7e8026dfa37e034db43d976adabe395c6018a2786f865f8dbff7c6871219b88a786e9f5324f
S 000000000000000207828efd345b1b05b92411e94fcd4a42e5d3152dbaa65c6e247d10e44841025ac01d7a370d554bb0f6e235129ea1317b1a126e10ed146c5e366d
S 00000000000000035790d3a181ea82b0d5ab1c3253b22d5573facee16a795c78e5e07581f43f52e97190ef43beac7818abb59bec929fecace8393b6609f2827861de5f610cac896a535db7a374a3d2
C 80000000000000027507554415652216fff64b22df44825ac8bfc78784d67e8355cbf51badb22e5cbc4e2b23f1377e7b4490b736934f3a9f8047271be599ab39089d0e9ac06a9e18a5c74c2da6f9f2296d15929b4986dc580361a7933ca46d3b8ae691
```

### Capture fragments
Server 1.4.0, client 1.4.0 (the original). An instruction in several datagrams (one instruction of the server).

key `H1xxu6pB5T41iiYnMkGENw`

| ms | to | seq | timestamp, reply | meaning |
|---|---|---|---|---|
| 1054 | client | 3 | 28546, none | fragment 0 of instruction 4 |
| 1054 | client | 4 | 28546, none | fragment 1 of instruction 4 |
| 1054 | client | 5 | 28546, none | from 3 to 4, ack 4, drop before 2; echo ack 4, bytes `\x1b[0;38;5;144mc\x1b[0;38;5;241ma\x1b[0;38;5;205m6\x1b[0;38;5;206m5\x1b[0;38;5;127md\x1b[0;38;5;180m3\x1b[0;38;5;82m4\x1b[0;33m8\x1b[0;38;5;252m2\x1b...` (14098 bytes) |

```text
C 80000000000000037d25dd781bbb64d962330bcb423957b6555456f0f5da0c64fb8a46e79f0f392be054e6ee3e5e6c7d54a2911bc9ff81560624129760364256c9e83bba06bbe90deeb3e16f13005a6572fe17eda66662d9ebdcee3946547c0d2c60ad8d84a77a928d195d84f7714e81e284a9fa3060ff10d38e1332ba4f537653e0ad2168c8425b63230494a0ae5883d3f0bf299003770764a711d209ee2cf8711b9862aa38d30c199734606a8d5a8daa5f8c35e9bd408535c698663e7923884985dd8a7e7406f9684877fed772820025964da92cfff03ee5a15d1fc5c630f8b2208678fba20506505007fca1319a8fde3dd1a27a0f53081b5ac99d9754c0f4d4536bab7fa9902f6402771fa56c132e7f12f1d18fee2f36e3c5e4ba16f6aaacd088cfa8805df2bd7842edf27eb1dd6f1554c1bb14451693807abea159646911c5c32ebc9b4db1fd2bb86a699e739c221344631fe01ac65de114cca824b37df39b42185cb499649e6e02e9681266ece4793e446a34ce5f0a1d9b405ce55ede82d07c4d9d8c244b11ecc086d61dcfdb4ad0a1fcb28246e5ae8700fa844c017d0392a4386daeaf5ad6f2b57d39baecd0fcf7e91cef71d6158136666445b0742850fe88a23bbf7f614d587986c9ed4e8b2ec0a687333f77c994ffa5cae5b9d065730a19d83ad7b18a3d8b26ad55b6b02c6f2cbe1d6aafdc3bdd423ff62c08899b8c31bba2a7e6bb2c31d5e6d5f8bc7e8aebc173b6482125bb29d965d1a3817e18aae49e47d63ae3c3fb47a9ad7c235b47402c0c966578e3af92d7a3694f8ff0131b779e6ce414568acf38fcfca6c782fc3bbe1209fddd258d25e7c7b98a2e2da24607f33f5df24fa8dcbd8bbd04f27cf77708303792d90372f7e7e907747b946c36ad6ff3b2c664ed2736d587a4cdbcd0eab7ab5fef4f8a5d7f155371d1ae8d498c47bf4c135a7fc08de2e3dd655c1226dcbba27776b574e7d084c41eda8e4442feecbff1ff5a691e60fdd0fe0cb5d2b21bbee72bcf731560271a3bc048c72023cdd3fad73f722db82286fb96ad8f01ea9b09d2760f1b2a75b8e436cbdb0999c9e6cd5592a30f0bdade4034ea7b45d39337468374e9b7ee9c22a0cfa0c35f86d607f958ac38f341848b69d098074abfd3b50713f9150ecc38c23e1d78e27394a81248dfa075bca63c3bb456d617c54b03f69ae560572b7c80d0a399a7be4e168a0ebec1805db2f2cd6524b5a9034613b80c2915d4c85ea79c8b742bc8b714743ec25ede917553aba12818fa354df399401fb0cc3af5f756f008ae34a0355f71c0682e15272c25067d6b4392c19e46c28216305c4ed41acc7dfdedee996d0362bb60d5e12193601dcf7d9a29d37ec9f9171496193d5e22f160f6ae78a3997b44d231e4055127c20a0220fd43bd903f3911634e2bd1bc7d67142469e60c0e6e87963c8b181db7cf636c25595a8f3d67f987afa7c55736b6cdf854ce09d0a0af519468eefcc2a4566b8b4904303eed425b77ddc30f4897ee42f32eb092abecf04c69607f7117d4eaa92e832447fc34569e59c39c377b29712b67fc45e99c03d46aa6c81b7ba3076a798869e7d785517bac3e74ab7d26e0cc4e0373f322fb8f30449b8fc9d97e782aefc1f34eb8d70f7266c143cbf92cde3f7f8a5b24bba797506f60c3630408c1d727d47a884d1f066f918995d4b21b8b3e801359b82168c17683b600cf3a2db0dfe72a13e3b87845e439705f04451b8c058da91dfc8b5105f22f834e57d124fe
C 8000000000000004874beca7d97adedd01672af5a7b97e1be9e14b7f079a709dfd267a7da8eb1e975c9d878aaf52ed60e8647e3b4eb55b5837f25b753b56c4e63d3b9bb6d2e73a32fb080214ee27a1cf401516ca7bea37eff685a1126dac9345d65242a0fa6b7a9ea8d2d4b48b9c7cf3033060b8b9ed14341af82de2de65554bee73d5b38f78228887dfcacdad9ce5441da4af9f93c12e4284146a628a989a25900d900d8dddba9e735eac9a1ac3291d0db68ced2d2b37a476ae20cc78effdad7c751014278f2471843495d70c7bc7b71c36f2f8f0113955bb798479bbbe59babcc9c3c04380c6eaf93e6ad84936e8b5416aa502332aca76ad37db4ea5b9645041b421f2fa08cc929570410ea0ece3aad3144ffcb85371f36ffd8eea0204d22ea17e21e4a8726fa7f1acc02344e75bafb38b68b34c5ba994b6245099c0790eb1cb393bc692abd2401752f5ce946e08058512de98dfe507a2d8b1e5a625858506b70c874fbddf40b287496ebf283e4109873d8c91db244fa039e40c52761a50daf934df9d8669db8cb7677bc50048b6450755beeaf9971fb3e6e4a8189e87413d9df94c04bf7dfd04683c3b8ea05851ff54e1fbecf7ca801a5c31edc727e183585f12af3f8c80f97c55206727f27d18294d5a94206c48accfcd5348fe4155e04ce4db6102a28a1cd90ebbee1f2bdfd690819d289114f7fc0fc38f76dcbd4a168eb33d2b7e6367c3b936335f9247395ae15fe5eb4a2995aac1e028c5976b50a99140293a318ce0b400303b40bbbce4e612de1eb5d724e5251a766dc55eca3873516f9dcb7c9defbba76b76e7bc8d3771fe8437c809a460d582fda33da98632fd0064d57b92fe5d410bb6db4adbd6c75be50fe0b59e63b60dec2eea3207a051890e9236059cca06d7f4742663c9f83ef699b2500fc8ac349b8dff4e8a8e8a78add2f0ddd8f2d3fd7f3d4df86be630f491b8474adbfb01d17240915261e45abe09e12ba6b51fb7122e26e3b19e2cf7840bc8e99ed789389eb25106d399113b2330e5941cf1e4293f275887dea5ce2445dd8d5ef77e4e9f68c6d9381a518f2a581abb337da2538f78449c577885e3b01000e834673099d36cfbee4e84ab64e18dc8e14b80d555994528b0b19b7003ddfdffc66291ea0deb29ffb62032c7e2d462ab7ccf49a33e0a67d9b5ae23b14526d13635cdb8a780e15422624fb69c8ad9e316981701c6ba0d98893a243d4ad5e19e1b7e58e147623edc107a36fef6f48dde68a037e5cf702c9fdc7051581a506a220e62ac6f491304e4f151c0cd8efc953a6f947ca169ae5834624b9b6cd7d59bbcb4f9305f4df2637aac916f40b432bbd9115434755379dc5271271a54ef5a65d4725e610bcb1f1604c926ce23ea5935ebed8db58bc627241cff7d780d9b9f698ec3ab711f3b8c0f6ad9b50ae1aed6108e3985e129604b086649c78a7a83282996f7d648435b58cd7c6c0b4e6566c8ae2e4c4a6e60f81b994e6944d3af19e1fe9751dd8216f59cb3804921cc0da084bf5ceb87755c9996e69085ae08f2c9fd2412221a96932a785f233f20d49e02a0fa433e7c03a9610654f1c5c6b33cfd98a542de14408014952606c096cea817e72f7daf5d688eb58a1f834dc811e0923df77c7ab5782626b0cfb56dc1bf4c1fb47071f4dd6925d95afffa85c1a897b6bdbac8ee1ee17fe9c40ff8da7c65849d3dfc9c2527a5bfb72259220b5cab361ef1b2733fd9176a4ff681239c261cd3617fece193a4bca2de86
C 8000000000000005bb1008ef2cd89d597da121882ed40f1c2a042784d976bfb48da8e2e3581868ad4fe3cbd7ff1e7350a5728bdfe103ff93e4ceef5f976b0bb680a85bb8b048238dfbbafc27859c90bba9cde7f3ded65cee577101f7ca0500c52a4a15f18d79f85c45bd15f43b0d0dc4d15a2436467064a123d454601583fd9cb99d9cf1b27e8ad58532afea6b8e3ec7d3a338912771647493ef48b3976380fbc31df376acb236fdbc48d2dd94a380fa237b78a7034227afe909ef78d76c892683b3ea51035f4d562c6faac56bde84644bdb4689709d0a4b32ec9f0df85400555b36dd8d742005c93a42d10fd0dde9b9668719edcd7e1d8869870286b53463981c3d88456d96357817499ecf9976ffaf451ecb0ee7292eae3dd1f8f5b561bd6fe0969b620cb82d6fd2ed4097f695312cdba14bd4a059d945197783049a5231cef8e11e46b3b8b1604b4958720140678090fc199eff1588c836594e1157b0bf9122caad8245fd9f695c8f7cd3692157d82adaf177e369b9beef04686ea3a559e62406531b4b0a47795667d6477da612ff365a771bed288f57d2c38e95a81155342b24cd5f8af42489a9877dc17c4ebbbf605a552f4261bf31cabbf61449ea904338a901c81930a9f3f77e61c958d98e17e55da18f3189352a2171efaf9c2f335175fbf6c60e99f67675eb5bfd69ae252446babef4cf85ac89ab785f34b0fb3ccfdcd9119e3d6ec6fe799d75451b55ec66230306349c05
```

### Capture colours
Server 1.4.0, client 1.4.0 (the original). Colours, wide characters, title, modes, bell, scroll.

key `IXf+jkY7Zx+T90pnMYCDgw`

| ms | to | seq | timestamp, reply | meaning |
|---|---|---|---|---|
| 9 | server | 0 | 24485, none | from 0 to 1, ack 0, drop before 0; size 40 x 6 |
| 11 | client | 0 | 24487, 24485 | from 0 to 1, ack 1, drop before 0; size 40 x 6, bytes `\x1b[r\x1b[0m\x1b[H\x1b[2J\x1b[?25l\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x0a\x1b[K\x1b[1;1H\x1b[?25h\x1b[0m\x1b[?2004l\x1b[?1003l\x1b[?1002l\...` (131 bytes) |
| 113 | server | 1 | 24591, 24587 | from 1 to 2, ack 1, drop before 1; no diff |
| 113 | client | 1 | 24591, 24591 | from 1 to 2, ack 2, drop before 1; echo ack 1, bytes `\x0a` |
| 213 | server | 2 | 24691, 24691 | from 2 to 3, ack 2, drop before 2; no diff |
| 1004 | server | 3 | 25483, none | from 2 to 4, ack 2, drop before 2; keys `\x1b[31;42mrot \xe6\xbc\xa2\xe5\xad\x97\x1b[0m e\xcc\x81 \x1b[38;2;1;2;3mT\x1b[0m` |
| 1012 | client | 2 | 25491, 25491 | from 2 to 3, ack 4, drop before 2; bytes `\x1b[0;31;42mrot \xe6\xbc\xa2\xe5\xad\x97\x1b[0m e\xcc\x81 \x1b[0;38;2;1;2;3mT\x1b[0m` |
| 1063 | client | 3 | 25541, none | from 2 to 4, ack 4, drop before 2; echo ack 4, bytes `\x1b[0;31;42mrot \xe6\xbc\xa2\xe5\xad\x97\x1b[0m e\xcc\x81 \x1b[0;38;2;1;2;3mT\x1b[0m` |
| 1113 | server | 4 | 25592, 25592 | from 4 to 5, ack 4, drop before 4; no diff |
| 1605 | server | 5 | 26083, none | from 4 to 6, ack 4, drop before 4; keys `\x1b]2;title\x07\x07\x1b[?2004h\x1b[?1002h\x1b[?1006h` |
| 1613 | client | 4 | 26092, 26091 | from 4 to 5, ack 6, drop before 4; bytes `\x07\x1b]1;\x07\x1b]2;title\x07\x1b[?2004h\x1b[?1002h\x1b[?1006h` |
| 1663 | client | 5 | 26142, none | from 4 to 6, ack 6, drop before 4; echo ack 6, bytes `\x07\x1b]1;\x07\x1b]2;title\x07\x1b[?2004h\x1b[?1002h\x1b[?1006h` |
| 1714 | server | 6 | 26192, 26192 | from 6 to 7, ack 6, drop before 6; no diff |
| 2205 | server | 7 | 26684, none | from 6 to 8, ack 6, drop before 6; keys `\x0a\x0a\x0a\x0a\x0aend` |
| 2214 | client | 6 | 26692, 26692 | from 6 to 7, ack 8, drop before 6; bytes `\x1b[0m\x1b[1;6r\x1b[?25l\x1b[6;1H\x0a\x1b[r\x1b[6;13Hend\x1b[?25h` |
| 2264 | client | 7 | 26743, none | from 6 to 8, ack 8, drop before 6; echo ack 8, bytes `\x1b[0m\x1b[1;6r\x1b[?25l\x1b[6;1H\x0a\x1b[r\x1b[6;13Hend\x1b[?25h` |
| 2313 | server | 8 | 26792, 26792 | from 8 to 9, ack 8, drop before 8; no diff |
| 3005 | server | 9 | 27483, none | from 8 to END, ack 8, drop before 8; no diff |
| 3005 | client | 8 | 27484, 27483 | from 8 to 9, ack END, drop before 8; no diff |

```text
S 0000000000000000fbe593cc83997dbb7e6253b41521d3f0e8c7828495a3f12319a3777eff69ab0b4cc4b0e4bc6726d3f6fb8a01f53557c04607835f3e412983f3136da58de2d1f5a600a5138d2ac21c9742
C 8000000000000000f4a7544853f33521240bdec4c7e38b78eedbd634d891d264424dc0d6e0769d10401b402e09ba1f28db41eb91ef88e731aea7b9e6d5c8754b6d155f2a3ac4419a2e7118786569d207ddb4f3fdbe9dd99d9df8fa61781e1950b123d2dfa7215c30c92094fe3ad70451a5a423625c6779846124fbb260ec45b51cf1c25c81f2c4954b9b97688e31be581617195b6f7bdb2ca8
S 00000000000000015c777a7cdc0b1fc572fab0eeb252e088b03abf9d91dbe1cea75df979aa802bf06e4ef4239489eda9b66b5aafd03eeec8ae6d02a7cf666401e6
C 800000000000000139bf56386a0ed1e2b7e62487024fe1d2ec2b251b88809788c4dc88353000197800ad9fba3c3b967f1872a493587bbee80ff208eb74263577a4ab9c64ef5a5d285b05a6d80da441d9c94e05f6ff
S 00000000000000025d5dba5b76d51df2c03bd9edf83bf7fd081432b74e6c53611863229b5f69a4a247dd46791a2f8246a251158bca8f4cb2168f017f14463c8b
S 00000000000000036bf4935e5fd2323c1285d70ad0ef69b6641f836ecfaa77423fae4deb31d7564fca62fe0fd07afcdaf06d484ffb60a929c0292436a30f18f775bbbe970860608fbb2981cbec8acb0236e3a30bd1c4f21811ee5608db34012a16e0b9d325bf89b25eadda1e14a0
C 80000000000000023aebd4e110f5356edd4d375cb375665dc5abc08b0ee14e4bcdde8584abb95fb7aa6b3bcc700344adb365d65a15869a6bdf6bf6f9315fd6d5c4fff2c4cc9bd5db28c677e8c4fae361f60a91290d79d0b8a7dbd3584e7feee93215956690bd11e1d316249c92
C 8000000000000003163e0bf750c5eaed08b5208e92dfff1e0a6bb2af674347e56a367d62adbadce317bbdf32018e4fad32a94ba5130e8c3668d01dd508231d961eaea86462f539264f2dbaaafe38f0d9bbd3aaf55f0bf3e57cddd8147f625ef9adb8ce691ca5138f8f8226833e9ab15c6e4d1901bb28f3ea7eaf5f
S 000000000000000466d3ba61fe56863f2bdac69240bc7da5e22228e7cc80aa4d8e71a7784fe0494d5f39cf49a57d22e83668179999d379414f72f0724cf60092cf4e908a13f3c8a38f1c291a
S 00000000000000057a37d2559eaa3f3f76ee949aeacbd6848cc726ba7aa348b202c7d7995983b5da1ab335da9fdc1efc876725a7e6e975af7fc9087c59b2e7e6bd2e7ac1da30f869f38e59fffd39b53a02c0dbc4e2ef657d2bb5a62372f538f8c38289e36d291cf08dbb7d015828ea
C 8000000000000004edb434050c3f9775b54703fd7736dfdce5451b82d1372844e74bab781825ac754681e101336c75076fb17b4a6182789c4311bc6e3fcab2fa2ab85f0e229350eb8657c39bca4469c3c23b0e1f6f820ca0a28e3e50e6fcbdec762d1e0c80f9d44b8c3d
C 80000000000000054a7742051b8cbfdada0f3b7b9246c38873d63983984216b726fa24cf4002004aeab5efeb8e9dc79f0d07732b3046a9b3a8183d5613683de5f4c9403f6d7e7b2723fbbda21bfcf3ecc97c04204af2980799f60536398b659627569f052eec81706a26716c623eaac992
S 000000000000000629b92c66375591240ab1853f2b0d009d3e96fae158aabce70f42355d43fcef837e6cc8e1bfca10cce6de048203b36f15c06963f6daea8ed2b95fb835e787cca70e
S 000000000000000766be597799dbbb87179d0d4b71f9d9618960835a12830c7c86bb773bedf518b5299419a5926dd31a7bc14851159b30a8252f105b5c93aa647376fbb1d6c03474d2be
C 8000000000000006ddfa57ca9315c858aaa64ff284b5e63261bb0083fae80ccf89ca21656a77ddedef6c42b454b5378f2836a6fdfae7c2b313026c9b6a5f75e058920a1340cd169e7c9ae5d1dc53e50aedbb41719eb132c9d7debf0311de195ac7991e288f78141f118742326de52be9de87bc
C 800000000000000771f89f560835ebfafa9850a7b903af6a783bfb059b65b6f39c9ab3ff34dbd3ab4d76420806dd2714f28fb7c40623f4013e9d111714eb444937679993792576036b48a8673696855223dd287800840d388b7a97802cef157e800eba4402524b2f56a60eba0145b3d3
S 000000000000000860e082fb6797869faecf457f999a719e6635a1fc615646e9bd203f1b5db040ffc78695d275e2c777589bd2f72e5b896bf6b3d4bf0b229769a499ce460fa0f649be3aab2b
S 00000000000000093eef389a8cbf5f6f5a72253328438e551080a06930ddd33cc2f000f0ca8beb1fc1e6fc686570734f14d691c86b433da1ef2fcc99e67bae03fcfc5fc4384d3a52
C 80000000000000084f4e8fce84ef8495c99467d7f9bcb5fd1651e6a184dd340e2ce0d06d2920f82743b56c3fb3eff1b9b0530209b3c32d4f07ff8f1c2e65785ef7fdbdfb8dd6609b4b2d2ecd63fb
```

### Capture older-state
Server 1.4.0, client 1.4.0 (the original). Our packets to the server are lost for 0.7 s: the server goes back to an older state (the part around the loss; repeated datagrams left out). Look at `from`: it stays at 17 while our acks are lost.

key `J6ZFtEmwqgsC5GPahLOW8A`

| ms | to | seq | timestamp, reply | meaning |
|---|---|---|---|---|
| 1503 (lost) | server | 15 | 31007, 31007 | from 15 to 16, ack 18, drop before 15; keys `two ` |
| 1545 | client | 18 | 31049, none | from 17 to 19, ack 15, drop before 17; bytes `..` |
| 1646 | client | 19 | 31150, none | from 17 to 20, ack 15, drop before 17; bytes `...` |
| 1748 | client | 24 | 31252, none | from 17 to 21, ack 15, drop before 17; bytes `....` |
| 1853 | client | 29 | 31357, none | from 17 to 22, ack 15, drop before 17; bytes `.....` |
| 1954 | client | 34 | 31459, none | from 17 to 23, ack 15, drop before 17; bytes `......` |
| 2055 | client | 39 | 31559, none | from 17 to 24, ack 15, drop before 17; bytes `.......` |
| 2156 | client | 44 | 31660, none | from 17 to 25, ack 15, drop before 17; bytes `........` |
| 2205 | server | 21 | 31709, 31708 | from 15 to 16, ack 25, drop before 15; keys `two ` |
| 2216 | client | 47 | 31720, 31720 | from 25 to 26, ack 16, drop before 25; bytes `two ` |
| 2253 | client | 48 | 31757, none | from 25 to 27, ack 16, drop before 25; bytes `two .` |
| 2273 | client | 49 | 31777, none | from 25 to 28, ack 16, drop before 25; echo ack 16, bytes `two .` |
| 2316 | server | 22 | 31820, 31820 | from 16 to 17, ack 28, drop before 16; no diff |

```text
S 000000000000000f25dd400cb45deef3d927f8eba339ec76544e5dc26f4b9598d056e82b1cf9ba7875a51f63c8f363836c1efb2fa0aa0f45f8cf25efd98dfba6faf5c4048f3a6448aed7d9de9255
C 800000000000001253028934052ef7f85a57ea8a767d470c28ec8bd85a12566c49424b0d08d863f8779f2591d2b6f12d5ce099c1fe43c79dd199ae5d1d663bf6b932620092214fb7ecbceef5
C 8000000000000013ca755b76d1465891eb2ec8c1f00fdee55c9025ad8e538067f326c127451931ff94adb3275b4c88f6e608f763d8d71558bc59b6a8b95b139351f9390222be6c39a9579fc5a6
C 8000000000000018cb4985f4c51b5c7c53560186395524c71bf4835d83a1ab848e6a5cefd7cb7e4393384e110c871ba6fc3081a7a3a5f2df4116ec05b57e0c49efa256bd69f551
C 800000000000001d294e218abad3fcdc4ccf37653005f34b127fa4e003c503dad3fcb7fe54e6797ba4bd8790f47f6355e5cd3af3582ccc19027e118bd014c5c06fc4199a
C 80000000000000224e04eb1976026b3761e7cd863870af12fcfa7b7623a702ccdac15d999388e0562c01a5f0e5b87a067e1a37db3fe0152304d856af3d911c000187a3bef9c3c6425d9e74a81ca6c5228fd1bb
C 8000000000000027615edb775032cdac996d6255749baf44e724fc444bf40bd0ab3c72ada17381d77f64e8cd651d49a6e1d8ddb3e5e1c22437397245decc6393a314b03456406c1387a12fcac6b242
C 800000000000002c50983aca10c6aa9c161cf2699f7ec08ebecba65cc544c5ed4c8db66ce401923cdbd443e5706332f89239d4be91d989b605493b61e4181b8a5bbed117e8fdb635b0efa804fc
S 00000000000000152fe4c4af8ff85cb3a1ef92b3743c4f8b076365208f42908b4167a21facbebbe281b8809c86476bd0d40599d86a333447b69a8b889f9c855ac21e205b9e9ce56fa3370e1c001e835d5519
C 800000000000002fd1b08c1cc63a600b3bfbd593776fa4c7124e8787c9f0cab35f2205dcebe8d9c25341486e36ddf1571ec1d5851562dbc10e663929f68ea37e63d7f6395c11663b6a
C 8000000000000030aa30946866cf47840f779905d673933776e03b6d0d4cdf6ab19a3ac19dcd3410969724c2501c585d4a3466ba3ae03f9cf8a825de711444b16f86fd3df30a6419d09d1cab9f09d55c
C 80000000000000312ae86d1a1efbf6106748e1b22e5fe0e4565098d17d0b81acfd60eb001c328441a567c7f0420f251f7f3b2ed8d6d2b9f8a375f742fb094401a2578ad3ff9695926a8a1137c91b4994
S 0000000000000016ac63e7965b282f17f68dc7eb6db409c51b981d744456a8e28fc5808c8e193d78c9d6318439a9ed318ea4302183f249ffb7b0fd068c00405185709c77b6cc2d72
```

## 10. The probe
The scripts and the full captures are kept outside the repository with the test tools (`mosh-probe`, with a README). The character widths of both hosts are there too (`width-new.txt`, `width-old.txt`); step 6 takes them as test data. For Rust tests the vectors above are enough: key, direction, datagram, and what must come out.
