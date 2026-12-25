#!/usr/bin/env python3
"""The three pictures of the Windows installer (packaging/windows/myxterm.wxs), drawn from the app icon. Needs Pillow.

    python3 packaging/windows/installer-images.py

8-bit BMP: Windows Installer reads nothing newer that every Windows shows, and 256 colours keep the .msi small.
"""
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent
ICON = Image.open(HERE.parent / "icon" / "png" / "tile-256.png").convert("RGBA")
DARK, WHITE = (20, 24, 38), (255, 255, 255)


def picture(name, size, blocks, icon, at):
    """`blocks`: (box, colour) painted on white; the icon `icon` px wide at `at`."""
    im = Image.new("RGB", size, WHITE)
    for box, colour in blocks:
        im.paste(colour, box)
    logo = ICON.resize((icon, icon), Image.LANCZOS)
    im.paste(logo, at, logo)
    im.quantize(256, dither=Image.Dither.NONE).save(HERE / name)


# The left strip of the first and last page; the rest of those pages has the dialog's own colour (a checkbox in an
# installer dialog can't be see-through, so a white page would show a grey box around it).
picture("installer-side.bmp", (164, 312), [((0, 0, 164, 312), DARK)], 96, (34, 40))
# The pages WiX brings itself (cancelled, failed): strip and white.
picture("installer-dialog.bmp", (493, 312), [((0, 0, 164, 312), DARK)], 96, (34, 40))
# The header of the progress page.
picture("installer-banner.bmp", (493, 58), [], 42, (440, 8))
