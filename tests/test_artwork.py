import base64
import hashlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
import catalog


class ArtworkCache(unittest.TestCase):
    def test_selects_largest_thumbnail_independently_of_order(self):
        covers = [
            {"url": "https://example.test/large.png", "width": 320, "height": 320},
            {"url": "https://example.test/small.png", "width": 40, "height": 40},
        ]
        for thumbnails in (covers, covers[::-1]):
            item = catalog.item({"videoId": "track", "thumbnails": thumbnails})
            self.assertEqual(item["cover"], covers[0]["url"])

    def test_recovers_invalid_cache_and_preserves_wide_cover_edges(self):
        url = "https://example.test/wide.png"
        image = Image.new("RGB", (160, 90), "white")
        image.paste("red", (0, 0, 24, 90))
        image.paste("blue", (136, 0, 160, 90))
        output = io.BytesIO()
        image.save(output, format="PNG")
        response = Mock(ok=True, content=output.getvalue())
        name = hashlib.sha256(url.encode()).hexdigest() + ".json"
        def png(variant):
            return Image.open(io.BytesIO(base64.b64decode(variant["png"])))

        with tempfile.TemporaryDirectory() as cache:
            target = Path(cache) / "art-v3" / name
            target.parent.mkdir()
            target.write_text('{"version":4,')
            with patch.object(catalog.requests, "get", return_value=response) as request:
                artwork = catalog.artwork(url, cache)
                request.assert_called_once_with(url, timeout=8)
                with png(artwork["fit"]) as wide, png(artwork) as crop:
                    self.assertEqual(wide.getpixel((1, 160)), (255, 0, 0))
                    self.assertEqual(wide.getpixel((318, 160)), (0, 0, 255))
                    self.assertEqual(crop.getpixel((1, 160)), (255, 255, 255))
                self.assertEqual(catalog.artwork(url, cache)["png"], artwork["png"])
                self.assertEqual(request.call_count, 1)

                bad = json.loads(target.read_text())
                bad["pixel_png"] = base64.b64encode(b"not a PNG").decode()
                target.write_text(json.dumps(bad))
                self.assertEqual(catalog.artwork(url, cache)["pixel_png"], artwork["pixel_png"])
                self.assertEqual(request.call_count, 2)
                self.assertEqual(list(target.parent.iterdir()), [target])
