import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
import catalog


class CookieFileSession(unittest.TestCase):
    def test_sapisid_session_cookie_uses_original_scoped_cookie_header(self):
        contents = (
            "# Netscape HTTP Cookie File\n"
            "#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tfixture\n"
            ".youtube.com\tTRUE\t/watch\tTRUE\t0\twatch_only\tfixture\n"
            ".example.org\tTRUE\t/\tTRUE\t0\tunrelated\tfixture\n"
        )
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "export with spaces.txt"
            path.write_text(contents, encoding="utf-8")
            req = {"cookie_file": str(path), "lang": "en"}
            with patch("ytmusicapi.ytmusic.get_visitor_id", return_value={"X-Goog-Visitor-Id": "fixture"}), \
                    patch.object(catalog.requests.Session, "request", autospec=True) as request:
                api = catalog.cookie_file_api(req)
                self.assertEqual(api.sapisid, "fixture")
                api._session.get(catalog.MUSIC_API + "account/account_menu", headers=api.headers)
                headers = request.call_args.kwargs["headers"]
                self.assertEqual(headers["cookie"], "SAPISID=fixture")
                self.assertTrue(headers["authorization"].startswith("SAPISIDHASH "))
                api._session.get("https://example.org/", headers=api.headers)
                headers = request.call_args.kwargs["headers"]
                self.assertNotIn("cookie", headers)
                self.assertNotIn("authorization", headers)
            self.assertEqual(path.read_text(encoding="utf-8"), contents)

    def test_expired_cookie_cannot_log_in_as_guest(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "expired.txt"
            path.write_text(
                "# Netscape HTTP Cookie File\n"
                ".youtube.com\tTRUE\t/\tTRUE\t1\tSAPISID\tfixture\n",
                encoding="utf-8",
            )
            with patch.object(catalog, "YTMusic") as client:
                with self.assertRaisesRegex(catalog.SessionError, "no active YouTube Music session"):
                    catalog.dispatch({"op": "login", "key": "", "cookie_file": str(path), "lang": "en"})
                client.assert_not_called()
