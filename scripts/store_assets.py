"""Draws the Store package's icons (app/windows/store/assets) from assets/icon/icon.png. Needs Pillow."""
from pathlib import Path

from PIL import Image

root = Path(__file__).resolve().parent.parent
icon = Image.open(root / "assets/icon/icon.png").convert("RGBA")
icon = icon.crop(icon.getbbox())
out = root / "app/windows/store/assets"


def draw(name, size, part=1.0):
    """The icon in the middle of a clear square, `part` of its width."""
    picture = Image.new("RGBA", (size, size))
    small = icon.copy()
    small.thumbnail((round(size * part),) * 2, Image.LANCZOS)
    picture.paste(small, ((size - small.width) // 2, (size - small.height) // 2))
    picture.save(out / f"{name}.png", optimize=True)


for scale in (100, 200):
    draw(f"StoreLogo.scale-{scale}", 50 * scale // 100)
    draw(f"Square44x44Logo.scale-{scale}", 44 * scale // 100)
    draw(f"Square150x150Logo.scale-{scale}", 150 * scale // 100, 0.6)
# the taskbar, Start and Explorer; "unplated" goes without a coloured square behind it
for size in (16, 24, 32, 48, 256):
    for form in ("", "_altform-unplated", "_altform-lightunplated"):
        draw(f"Square44x44Logo.targetsize-{size}{form}", size)
