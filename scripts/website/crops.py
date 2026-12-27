#!/usr/bin/env python3
"""Website screenshots: import real MyXterm captures, then cut 1:1 detail crops from them.

    python3 scripts/website/crops.py                  # cut the detail crops from website/assets/shots1120/
    python3 scripts/website/crops.py --import DIR     # first copy the captures in DIR into the site, then crop

DIR holds one folder per system, as the QA capture runs write them:

    DIR/macos/macos-<name>.png      1120 x 700, window only            -> website/assets/shots1120/<name>.png
                                                                          and docs/screenshots/<name>.png
    DIR/windows/windows-<name>.png  1122 x 732, window with title bar  -> website/assets/os/windows-<name>.png
    DIR/linux/linux-<name>.png      1130 x 734, window with title bar  -> website/assets/os/linux-<name>.png
    DIR/owner/<file>.png            larger captures of live sessions   -> website/assets/remote/<name>.png

Every step is a crop at native pixels (FRAMES, OWNER, EXTRA): no resampling, compositing or retouching. A crop removes
pixels that are not MyXterm (the 1 px of desktop around a Windows capture, a sidebar with private session names, another
program's window). Requires Pillow (lossless PNG optimisation) or, on macOS, sips.
"""
from pathlib import Path
import shutil
import subprocess
import sys

REPO = Path(__file__).resolve().parents[2]
ROOT = REPO / 'website' / 'assets'
NEW = ROOT / 'shots1120'
OUT = ROOT / 'crops'
DOCS = REPO / 'docs' / 'screenshots'

# The 12 captures each system has (macOS, Windows, Linux).
NAMES = ('hosts-dark', 'hosts-light', 'hosts-high-contrast', 'terminal-highlight-dark', 'terminal-split-dark',
         'palette-dark', 'editor-dark', 'settings-dark', 'hostkey-dark', 'prod-strip-dark', 'files-dark',
         'commander-dark')

# Per system: where its captures go and the window frame to keep (left, top, width, height); None keeps all.
# Windows: 1 px of desktop on every side of the 1122 x 732 capture. Linux: the 1 px window-manager border.
FRAMES = {
    'macos': (NEW, None),
    'windows': (ROOT / 'os', (1, 1, 1120, 730)),
    'linux': (ROOT / 'os', (1, 1, 1128, 732)),
}
# Single captures that need a tighter frame than their system's (system, name): rectangle in the raw capture.
# windows terminal-split-dark: a Windows "Run" box covers the bottom left; keep the rows above it.
EXCEPTIONS = {('windows', 'terminal-split-dark'): (1, 1, 1120, 578)}
# Captures not copied into the site (system, name): why. 
SKIP = {
    ('linux', 'editor-dark'): 'no page shows it',
    ('linux', 'hosts-high-contrast'): 'no page shows it',
    ('linux', 'hosts-light'): 'no page shows it',
    ('linux', 'palette-dark'): 'no page shows it',
    ('linux', 'settings-dark'): 'no page shows it',
    ('linux', 'terminal-highlight-dark'): 'no page shows it',
    ('windows', 'editor-dark'): 'no page shows it',
    ('windows', 'hosts-high-contrast'): 'no page shows it',
    ('windows', 'settings-dark'): 'no page shows it',
    ('windows', 'terminal-highlight-dark'): 'no page shows it',
    ('linux', 'hostkey-dark'): 'shows a real login',
    ('linux', 'files-dark'): 'shows a real login',
    ('linux', 'commander-dark'): 'shows a real login',
    ('linux', 'prod-strip-dark'): 'shows a real login',
    ('macos', 'hostkey-dark'): 'shows a real login and address',
    ('macos', 'files-dark'): 'shows a real login and address',
    ('macos', 'commander-dark'): 'shows a real login and address',
    ('macos', 'prod-strip-dark'): 'shows a real login and address',
}

# Owner captures (macOS, 1494 or 1694 px wide): cut off the Sessions sidebar (x < 260), which lists private session
# names, and everything above the remote desktop (tabs and strip name the address and the login).
OWNER = {
    'rdp-windows': ('mac-rdp-windows-split.png', (260, 99, 1434, 952)),
    'rdp-linux': ('mac-rdp-linux-split.png', (260, 126, 1434, 925)),
}
# Addresses that were published with a real login or a private address in the picture. Other sites link to them, so
# they stay, with the picture of the invented hosts that shows the same thing.
KEPT_ADDRESSES = {
    'website/assets/shots1120/files-dark-1-0.png': 'v1-workstation-dark',
    'website/assets/shots1120/commander-dark.png': 'v1-compare-dark',
    'website/assets/shots1120/prod-strip-dark-1-0.png': 'v1-split-prod-dark',
    'website/assets/remote/ssh-files-1-0.png': 'v1-workstation-dark',
    'website/assets/remote/ssh-commander-1-0.png': 'v1-compare-dark',
    'docs/screenshots/files-dark.png': 'v1-workstation-dark',
    'docs/screenshots/commander-dark.png': 'v1-compare-dark',
    'docs/screenshots/prod-strip-dark.png': 'v1-split-prod-dark',
}

# Copies of imported files under other names: destination: source (paths under the repository).
EXTRA = {
    # The Microsoft Store post (news 2026-12-04) shows the Windows build.
    'website/assets/news/store-windows/hosts.png': 'website/assets/os/windows-hosts-dark.png',
    'website/assets/news/store-windows/split.png': 'website/assets/os/windows-terminal-split-dark.png',
    'website/assets/news/store-windows/palette.png': 'website/assets/os/windows-palette-dark.png',
    'website/assets/news/store-windows/light.png': 'website/assets/os/windows-hosts-light.png',
    # The README's close-confirmation shot: the PROD tab close dialog, captured on Windows.
    'docs/screenshots/close-confirm-dark.png': 'website/assets/os/windows-prod-strip-dark.png',
}

# Open Graph card (the share image of every page): 588 rows of the workstation capture from the tab bar down at native scale, with a
# plain margin up to 1200 x 630.
OG = ('v1-workstation-dark', (0, 36, 1120, 588), 'website/assets/og-card-1-0.png')

# Detail crops of the macOS captures in shots1120: name: source, rectangle (left, top, width, height).
CROPS = {
    'hero-hosts-dark': ('hosts-dark', (260, 70, 720, 440)),
    'hero-hosts-light': ('hosts-light', (260, 70, 720, 440)),
    'hosts-detail': ('hosts-dark', (260, 145, 720, 300)),
    'highlight-detail': ('terminal-highlight-dark', (260, 75, 760, 250)),
    'split-detail': ('terminal-split-dark', (260, 70, 760, 180)),
    'palette-detail': ('palette-dark', (240, 125, 640, 245)),
    'editor-detail': ('editor-dark', (220, 0, 680, 700)),
    # The right column of Favorites: one PROD and one STG card.
    'hosts-theme-light': ('hosts-light', (624, 176, 348, 200)),
    'hosts-theme-high-contrast': ('hosts-high-contrast', (624, 176, 348, 200)),
    'hosts-theme-dark': ('hosts-dark', (624, 176, 348, 200)),
    # Release 1.0.0, invented hosts (the v1-* captures). Pages use the WebP copy (cwebp -q 90) with the PNG as fallback.
    'v1-workstation-detail-dark': ('v1-workstation-dark', (260, 36, 760, 420)),
    'v1-workstation-detail-light': ('v1-workstation-light', (260, 36, 760, 420)),
    'v1-hosts-detail': ('v1-hosts-dark', (264, 372, 720, 300)),
}

try:
    from PIL import Image
except ImportError:
    Image = None


def size(path):
    if Image:
        with Image.open(path) as im:
            return im.size
    out = subprocess.run(['sips', '-g', 'pixelWidth', '-g', 'pixelHeight', str(path)], check=True,
                         capture_output=True, text=True).stdout.split()
    return int(out[out.index('pixelWidth:') + 1]), int(out[out.index('pixelHeight:') + 1])


def crop(src, rect, dest):
    """Copy src to dest, cut to rect (left, top, width, height) at native pixels; None copies it whole."""
    dest.parent.mkdir(parents=True, exist_ok=True)
    w0, h0 = size(src)
    x, y, w, h = rect or (0, 0, w0, h0)
    if x + w > w0 or y + h > h0:
        raise ValueError(f'{dest.name}: crop {rect} exceeds {src} ({w0}x{h0})')
    if Image:
        with Image.open(src) as im:
            im.crop((x, y, x + w, y + h)).save(dest, optimize=True)
    elif rect is None:
        shutil.copyfile(src, dest)
    else:
        subprocess.run(['sips', '-c', str(h), str(w), '--cropOffset', str(y), str(x), str(src), '--out', str(dest)],
                       check=True, stdout=subprocess.DEVNULL)
    print(f'{dest.relative_to(REPO)} {w}x{h} {dest.stat().st_size // 1024} KB <- {src.name}')


def import_captures(base):
    for system, (folder, frame) in FRAMES.items():
        for name in NAMES:
            if (system, name) in SKIP:
                print(f'skip {system} {name}: {SKIP[system, name]}')
                continue
            src = base / system / f'{system}-{name}.png'
            if not src.exists():
                print(f'skip {system} {name}: no capture')
                continue
            rect = EXCEPTIONS.get((system, name), frame)
            dest = folder / (f'{name}.png' if system == 'macos' else f'{system}-{name}.png')
            crop(src, rect, dest)
            if system == 'macos':
                crop(dest, None, DOCS / f'{name}.png')
    for name, (file, rect) in OWNER.items():
        src = base / 'owner' / file
        if src.exists():
            crop(src, rect, ROOT / 'remote' / f'{name}.png')
        else:
            print(f'skip {name}: no capture {file}')
    for dest, src in EXTRA.items():
        if (REPO / src).exists():
            crop(REPO / src, None, REPO / dest)


def share_card():
    stem, rect, dest = OG
    crop(NEW / f'{stem}.png', rect, REPO / dest)
    if Image:
        with Image.open(REPO / dest) as im:
            card = Image.new('RGB', (1200, 630), '#0e0f12')
            card.paste(im.convert('RGB'), ((1200 - im.width) // 2, (630 - im.height) // 2))
        card.save(REPO / dest, optimize=True)
    else:
        subprocess.run(['sips', '-p', '630', '1200', '--padColor', '0E0F12', str(REPO / dest)], check=True,
                       stdout=subprocess.DEVNULL)


def main(argv):
    if argv[:1] == ['--import']:
        if len(argv) != 2:
            sys.exit('usage: crops.py [--import DIR]')
        import_captures(Path(argv[1]).expanduser())
    elif argv:
        sys.exit('usage: crops.py [--import DIR]')
    OUT.mkdir(exist_ok=True)
    for name, (stem, rect) in CROPS.items():
        src = NEW / f'{stem}.png'
        if not src.exists():
            print(f'skip {name}: no source')
            continue
        crop(src, rect, OUT / f'{name}.png')
    for dest, stem in KEPT_ADDRESSES.items():
        crop(NEW / f'{stem}.png', None, REPO / dest)
    share_card()


if __name__ == '__main__':
    main(sys.argv[1:])
