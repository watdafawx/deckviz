"""Generate plugin images and the bundled 32-key XL "Visualizer" profile."""
import json, uuid, zipfile
from pathlib import Path
from PIL import Image, ImageDraw

PLUGIN = Path(__file__).resolve().parent.parent / "plugin" / "com.deckviz.visualizer.sdPlugin"
IMGS = PLUGIN / "imgs"

def bars(size, bg=(0, 0, 0, 0), fg=(255, 255, 255, 255)):
    img = Image.new("RGBA", (size, size), bg)
    d = ImageDraw.Draw(img)
    heights = [0.45, 0.8, 0.6, 0.95, 0.55]
    w = size / (len(heights) * 2 + 1)
    for i, h in enumerate(heights):
        x0 = w * (i * 2 + 1)
        d.rectangle([x0, size * (1 - h * 0.85) - size * 0.05, x0 + w, size * 0.9], fill=fg)
    return img

for s, suffix in ((72, ""), (144, "@2x")):
    Image.new("RGB", (s, s), (0, 0, 0)).save(IMGS / f"black{suffix}.png")
for s, suffix in ((20, ""), (40, "@2x")):
    bars(s).save(IMGS / f"action{suffix}.png")
for s, suffix in ((28, ""), (56, "@2x")):
    bars(s).save(IMGS / f"category{suffix}.png")
for s, suffix in ((256, ""), (512, "@2x")):
    bars(s, bg=(10, 10, 14, 255), fg=(0, 220, 120, 255)).save(IMGS / f"plugin{suffix}.png")

key = {"Name": "Visualizer Key", "Settings": None, "State": 0,
       "States": [{"FFamily": "", "FSize": "", "FStyle": "", "FUnderline": "", "Image": "",
                   "Title": "", "TitleAlignment": "", "TitleColor": "", "TitleShow": ""}],
       "UUID": "com.deckviz.visualizer.blank"}
manifest = {"Actions": {f"{c},{r}": key for c in range(8) for r in range(4)},
            "DeviceModel": "20GAT9901", "Name": "DeckViz Visualizer", "Version": "1.0"}
root = f"{str(uuid.uuid4()).upper()}.sdProfile"
out = PLUGIN / "profiles" / "Visualizer.streamDeckProfile"
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
    z.writestr(f"{root}/manifest.json", json.dumps(manifest, separators=(",", ":")))
print("assets + profile written:", out)
