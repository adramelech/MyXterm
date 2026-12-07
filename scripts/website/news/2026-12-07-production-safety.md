---
title: Production safety: knowing which host you are on
slug: production-safety
publish: 2026-12-07
summary: How MyXterm marks production: identity strips on every pane, PROD in words, "Connect to PROD" hints, and confirmations that Enter alone can't pass.
image: assets/crops/hosts-detail.png
image_alt: MyXterm Hosts page: saved sessions as cards, each with its user, address and a PROD or STG tag.
image_full: assets/shots1120/hosts-dark.png
image_caption: Host cards marked PROD and STG. Synthetic demo data.
---

Most terminal accidents are not exotic. Someone types the right command into the wrong window. MyXterm treats "which host is this, and is it production?" as a question the interface must answer everywhere, without relying on colour alone. Most of what follows landed on 27 and 28 November 2026.

## The identity strip

Every terminal pane has an identity strip that can't be hidden. Since 28 November it starts with a filled environment plate (PROD, STG, LAB or your own label) and its colour band, followed by the host and hops ([c281596](https://github.com/adramelech/MyXterm/commit/c281596)). Since 3 December you can define your own labels with a colour, and a label marked production-like gets every PROD safeguard ([#105](https://github.com/adramelech/MyXterm/pull/105)). In a split tab each pane has its own strip. The tab itself shows the most severe environment among its panes, so a tab with one production pane reads as production.

Telnet sessions keep a warning plate that says they are unencrypted.

## Selecting is not connecting

- On the Hosts page a single click selects a card. Double-click or Enter connects ([8b14f13](https://github.com/adramelech/MyXterm/commit/8b14f13)).
- Selecting a production host puts its identity in the status bar with the hint **↩ Connect to PROD** in red, in words ([8cda239](https://github.com/adramelech/MyXterm/commit/8cda239)).
- The command palette preselects a saved host only when your filter leaves exactly one, and never a production host. Its footer says "Connect to PROD" when Enter would do that ([326babf](https://github.com/adramelech/MyXterm/commit/326babf), [b5bf93a](https://github.com/adramelech/MyXterm/commit/b5bf93a), [#106](https://github.com/adramelech/MyXterm/pull/106)).

## Confirmations that Enter can't pass

On production, confirmation cards have no Enter default, so a reflexive Enter does nothing. Tab reaches every button, and Enter presses only the button that has focus ([#104](https://github.com/adramelech/MyXterm/pull/104)). Most cards also need a second press on the dangerous button. The rule covers:

- closing tabs or panes with live sessions ([258fce5](https://github.com/adramelech/MyXterm/commit/258fce5));
- overwrite, delete and permission changes in the Files panel ([7ffb76b](https://github.com/adramelech/MyXterm/commit/7ffb76b));
- copy, move and delete in the two-panel Commander ([f6e63d2](https://github.com/adramelech/MyXterm/commit/f6e63d2));
- reconnecting a dropped production pane: Enter does nothing, and R or Reconnect has to be pressed twice ([bcb06b5](https://github.com/adramelech/MyXterm/commit/bcb06b5), [#104](https://github.com/adramelech/MyXterm/pull/104), [#124](https://github.com/adramelech/MyXterm/pull/124));
- trusting a new host key on a production session ([fef3cb5](https://github.com/adramelech/MyXterm/commit/fef3cb5));
- opening an RDP or VNC session marked PROD ([5c7f4b9](https://github.com/adramelech/MyXterm/commit/5c7f4b9));
- pasting into a production pane: any paste with a line break asks first, because a line break runs the command ([#102](https://github.com/adramelech/MyXterm/pull/102)).

Some actions leave production out by default. Multi-input (typing into every pane of a tab at once) skips PROD panes until you include them with a deliberate second click ([cd56c0b](https://github.com/adramelech/MyXterm/commit/cd56c0b)). Tunnels never pick a carrier host for you, and never autostart through a PROD host ([737b696](https://github.com/adramelech/MyXterm/commit/737b696), [387de43](https://github.com/adramelech/MyXterm/commit/387de43)). "Open all" on a folder asks first when the folder holds a production session ([4b07f1b](https://github.com/adramelech/MyXterm/commit/4b07f1b)).

Some edits to a production session show the exact changes and need a second Save: changing where it connects (host, user, port, jump host, key or credential), turning agent forwarding on, or lowering its environment ([b4ff64b](https://github.com/adramelech/MyXterm/commit/b4ff64b)).

## Where it is written down

The rules come from the production-safety section of the UI specification ([UI_SPEC.md](https://github.com/adramelech/MyXterm/blob/main/docs/design/UI_SPEC.md)), which every feature has to follow. As of 28 November 2026 there is no policy file yet that could, for example, force logging on production panes. That is planned.
