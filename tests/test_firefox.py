import os
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
import catalog


class FirefoxSession(unittest.TestCase):
    def test_selected_site_and_container(self):
        with tempfile.TemporaryDirectory() as home:
            profile = Path(home) / ".mozilla/firefox/test.default"
            profile.mkdir(parents=True)
            with sqlite3.connect(profile / "cookies.sqlite") as db:
                db.execute("CREATE TABLE moz_cookies(host,name,value,path,expiry,isSecure,originAttributes)")
                db.executemany("INSERT INTO moz_cookies VALUES(?,?,?,'/',4102444800,1,?)", [
                    (".youtube.com", "__Secure-3PAPISID", "fixture", ""),
                    (".example.org", "unrelated", "fixture", ""),
                    (".youtube.com", "container_only", "fixture", "^userContextId=2"),
                ])
            with patch.dict(os.environ, {"HOME": home, "XDG_CONFIG_HOME": home}), patch.object(catalog, "YTMusic") as client:
                client.return_value.get_account_info.return_value = {"accountName": "Fixture"}
                self.assertEqual(catalog.dispatch({"op":"login", "key":"", "firefox":True}), ["Fixture"])
                headers = client.call_args.kwargs["auth"]
                self.assertEqual(headers["cookie"], "__Secure-3PAPISID=fixture")
                self.assertTrue(headers["authorization"].startswith("SAPISIDHASH "))

    def test_guest_does_not_import(self):
        with patch.object(catalog, "firefox_api") as imported, patch.object(catalog, "YTMusic") as client:
            client.return_value.get_home.return_value = []
            catalog.dispatch({"op": "home", "key": ""})
            imported.assert_not_called()

    def test_untyped_home_artist_opens_artist_page(self):
        artist = catalog.item({"browseId": "UCexample", "title": "Fixture Artist"})
        self.assertEqual(artist["kind"], "artist")
        with patch.object(catalog, "firefox_api") as authenticated:
            api = authenticated.return_value
            api.get_artist.return_value = {"songs": {"results": [{"videoId": "fixture", "title": "Track"}]}}
            tracks = catalog.dispatch({"op": artist["kind"], "key": artist["id"], "firefox": True})
            self.assertEqual(tracks[0]["title"], "Track")
            api.get_artist.assert_called_once_with("UCexample")
            api.get_album.assert_not_called()

    def test_untyped_home_album_and_playlist_keep_their_kind(self):
        self.assertEqual(catalog.item({"browseId": "MPREexample"})["kind"], "album")
        self.assertEqual(catalog.item({"browseId": "VLexample"})["kind"], "playlist")

    def test_previous_png_migrates_to_96_pixel_grid_without_network(self):
        import base64
        import hashlib
        import io
        import json
        from PIL import Image

        url = "https://example.test/cover.png"
        with tempfile.TemporaryDirectory() as cache:
            previous = Path(cache) / "art-v2"
            previous.mkdir()
            name = hashlib.sha256(url.encode()).hexdigest() + ".json"
            original = io.BytesIO()
            Image.new("RGB", (96, 96), (25, 42, 80)).save(original, format="PNG")
            (previous / name).write_text(json.dumps({"png": base64.b64encode(original.getvalue()).decode()}))
            with patch.object(catalog.requests, "get") as request:
                result = catalog.artwork(url, cache)
                request.assert_not_called()
            self.assertEqual(len(result["pixels"]), 96 * 96)
            self.assertEqual(tuple(result["pixels"][0]), (25, 42, 80))
            pixel_cover = Image.open(io.BytesIO(base64.b64decode(result["pixel_png"])))
            self.assertEqual(pixel_cover.size, (384, 384))
