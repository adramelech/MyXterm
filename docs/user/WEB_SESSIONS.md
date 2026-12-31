# Web sessions

A web session shows the web page of a device, for example a switch, a firewall or a printer, in a MyXterm tab. MyXterm never
starts a browser for it.

The page is drawn by the web engine of your system: WebKit on macOS. On Windows it will be Microsoft Edge WebView2 Runtime,
which comes with Windows 11 and with most installations of Windows 10. That part isn't switched on in released versions yet.
On Linux there are no web pages in tabs so far.

## What a page can and can't do

- A tab stays on the device it was opened for. A link to another host waits for your answer, and links that would open another
  program are refused.
- A certificate your system doesn't trust is shown with its fingerprint before anything loads. If you accept it, it holds for
  that host and port.
- Nothing is kept: cookies, sign-ins and cached files go when you close the tab. Two tabs share nothing.
- Camera, microphone, notifications and downloads are refused.
- Text that came onto the clipboard while a page had the keyboard waits on a card before it is pasted into a terminal, one line
  too. The card names the page's host.

## Switch web pages off

Settings > Security > **Web pages in tabs**. When it is off, the web engine never starts and open pages close. Use it if a new
version of the engine misbehaves.

## Windows: what Microsoft may receive

MyXterm sends nothing about you or your pages anywhere, and it switches off the engine's address checks and crash reports. The
engine is still a part of Windows made by Microsoft: it may send Microsoft its required diagnostic data, and MyXterm can't
switch that off.

While a page is open, the engine also asks Microsoft for updates of its own parts. That tells Microsoft the versions of the
engine and of Windows, the language, the size of the memory, what the processor can do and whether the computer is in a
domain, with ids of the request and of the engine's run. In our test, the address of the open page wasn't found in what the
engine sent to Microsoft. MyXterm leaves these updates on: they may bring corrections for the security of the engine.

If that isn't acceptable for you, switch web pages off.

## If there is no page on Windows

The tab says why. The usual reasons:

- Microsoft Edge WebView2 Runtime isn't installed. MyXterm doesn't install it.
- Windows is older than Windows 10 version 2004 or Windows Server 2022.
- A policy of your organization switches the engine off or changes how it loads pages.
- The engine's files aren't signed by Microsoft.
