"""Makes the program's brand icons from tool/icon_source.png (the AROPL
shield, 512 px), every one a rounded square with no sharp corner:
the in-app logo, the docs logo, the web dashboard icon, the Linux, macOS
and Windows app icons, the core's .exe icon and the Android TV banner.

The Android launcher icons (android/app/src/main/res/mipmap-*) came ready
made and are not touched. The tray icons are upstream's, kept as files.

Run from app/ (needs Pillow):  python tool/app_icons.py
"""
import os

from PIL import Image, ImageDraw, ImageFont

APP = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
ROOT = os.path.join(APP, '..')
SRC = Image.open(os.path.join(APP, 'tool', 'icon_source.png')).convert('RGBA')
RADIUS = 0.225  # corner radius as a share of the side, like a launcher tile


def rounded(img, radius):
    """img with its corners cut to a radius of `radius` px, smoothly."""
    w, h = img.size
    k = 4  # draw the mask big and shrink it, for a soft edge
    mask = Image.new('L', (w * k, h * k), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (0, 0, w * k - 1, h * k - 1), radius * k, fill=255)
    out = img.copy()
    out.putalpha(mask.resize((w, h), Image.LANCZOS))
    return out


def tile(size, inner=1.0):
    """The shield tile, `size` px; inner < 1 leaves a transparent margin."""
    side = round(size * inner)
    t = rounded(SRC.resize((side, side), Image.LANCZOS), side * RADIUS)
    out = Image.new('RGBA', (size, size))
    out.paste(t, ((size - side) // 2, (size - side) // 2))
    return out


def save(img, *path):
    img.save(os.path.join(ROOT, *path))


def main():
    save(tile(256), 'app', 'assets', 'logo.png')
    save(tile(256), 'docs', 'images', 'logo.png')
    save(tile(192), 'core', 'internal', 'service', 'web', 'icon.png')
    save(tile(256), 'app', 'linux', 'runner', 'resources', 'app_icon.png')
    mac = 'app/macos/Runner/Assets.xcassets/AppIcon.appiconset'.split('/')
    for s in (16, 32, 64, 128, 256, 512, 1024):
        # Apple's grid: the tile is 824 of 1024, with room around it.
        save(tile(s, 824 / 1024), *mac, f'app_icon_{s}.png')
    sizes = [(s, s) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)]
    for path in (('app', 'windows', 'runner', 'resources', 'app_icon.ico'),
                 ('core', 'internal', 'desktop', 'appicon.ico')):
        tile(256).save(os.path.join(ROOT, *path), sizes=sizes)
    # Android TV banner, 320 x 180: the shield and the name on black.
    banner = Image.new('RGBA', (320, 180), (0, 0, 0, 255))
    banner.paste(tile(120), (16, 30), tile(120))
    ImageDraw.Draw(banner).text(
        (150, 90), 'AROPL VPN', fill=(240, 200, 90, 255), anchor='lm',
        font=ImageFont.load_default(size=28))
    save(rounded(banner, 24), 'app', 'android', 'app', 'src', 'main', 'res',
         'drawable-xhdpi', 'banner.png')


if __name__ == '__main__':
    main()
