import sys
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "src"))
import catalog


class TrackRadio(unittest.TestCase):
    def test_watch_playlist_returns_a_bounded_batch_of_unique_related_tracks(self):
        seed = "seed-track1"
        related = [
            {"videoId": f"related{i:04}", "title": f"Track {i}", "length": "3:07"}
            for i in range(25)
        ]
        with patch.object(catalog, "YTMusic") as client:
            watch_playlist = client.return_value.get_watch_playlist
            watch_playlist.return_value = {"tracks": [
                {"videoId": seed}, {"title": "Missing video"},
                {"videoId": "unavailable", "isAvailable": False},
                related[0], *related,
            ]}

            tracks = catalog.dispatch({"op": "radio", "key": seed})

        watch_playlist.assert_called_once_with(videoId=seed, radio=True, limit=20)
        self.assertEqual([track["id"] for track in tracks], [row["videoId"] for row in related[:20]])
        self.assertEqual(tracks[0]["kind"], "song")
        self.assertEqual(tracks[0]["seconds"], 187)
