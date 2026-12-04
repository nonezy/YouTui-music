"""Single request per worker. stdin/stdout carry one versioned JSON document."""
import json
import os
import random
import re
import sys
from functools import partial
from io import BytesIO
from pathlib import Path
from tempfile import NamedTemporaryFile
from urllib.parse import parse_qs, urlparse

import requests
from requests.adapters import HTTPAdapter
from urllib3.util import Retry
from ytmusicapi import YTMusic
from ytmusicapi.exceptions import YTMusicUserError


def thumbnail_url(covers):
    if isinstance(covers, dict):
        covers = covers.get("thumbnails") or [covers]

    def size(cover):
        width, height = cover.get("width"), cover.get("height")
        if not (isinstance(width, int) and isinstance(height, int) and width > 0 and height > 0):
            match = re.search(r"=w(\d+)-h(\d+)(?=-|$)", cover["url"])
            width, height = map(int, match.groups()) if match else (0, 0)
        return width * height, min(width, height), cover["url"]

    return max(
        (cover for cover in covers if isinstance(cover, dict)
         and isinstance(cover.get("url"), str) and cover["url"]),
        key=size, default={},
    ).get("url", "")


def item(raw, kind=None, parent=None):
    browse_id = raw.get("browseId") or ""
    kind = kind or raw.get("resultType")
    if not kind:
        if raw.get("videoId"):
            kind = "song"
        elif browse_id.startswith("UC"):
            kind = "artist"
        elif browse_id.startswith("MPRE") or raw.get("audioPlaylistId"):
            kind = "album"
        elif raw.get("playlistId") or browse_id.startswith("VL"):
            kind = "playlist"
    key = raw.get("videoId") if kind == "song" else browse_id or raw.get("playlistId") or raw.get("audioPlaylistId")
    if not key or kind not in ("song", "playlist", "artist", "album"):
        return None
    parent = parent or {}
    artists = raw.get("artists") or parent.get("artists") or []
    artist = artists[0] if artists and isinstance(artists[0], dict) else {}
    covers = raw.get("thumbnails") or raw.get("thumbnail") or parent.get("thumbnails") or []
    author = raw.get("author") or ""
    if isinstance(author, list):
        author = next((entry for entry in author if isinstance(entry, dict)), {})
    if isinstance(author, dict):
        author = author.get("name", "")
    duration = raw.get("duration_seconds") or raw.get("lengthSeconds") or 0
    if not duration:
        for part in (raw.get("duration") or raw.get("length") or "").split(":"):
            duration = duration * 60 + (int(part) if part.isdigit() else 0)
    return dict(kind=kind, id=key, title=raw.get("title") or raw.get("artist") or key,
                artist=artist.get("name") or str(author), aid=artist.get("id") or "",
                cover=thumbnail_url(covers), seconds=int(duration))


def artwork(url, cache):
    import base64
    import hashlib
    from PIL import Image, ImageOps

    def decode_png(encoded, size=None):
        with Image.open(BytesIO(base64.b64decode(encoded, validate=True))) as image:
            if image.format != "PNG" or (size and image.size != (size, size)):
                raise ValueError("Неверный формат обложки")
            image.load()
            return image.convert("RGB")

    def validate(variant):
        decode_png(variant["png"], 320)
        decode_png(variant["pixel_png"], 384)
        pixels = variant["pixels"]
        if len(pixels) != 96 * 96 or not all(
            isinstance(pixel, list) and len(pixel) == 3
            and all(type(value) is int and 0 <= value <= 255 for value in pixel)
            for pixel in pixels
        ):
            raise ValueError("Неверные RGB-данные обложки")

    def encode_png(image):
        with BytesIO() as buf:
            image.save(buf, format="PNG")
            return base64.b64encode(buf.getvalue()).decode("ascii")

    def render(image):
        pixels = image.resize((96, 96), Image.Resampling.BOX)
        return {"png": encode_png(image),
                "pixel_png": encode_png(pixels.resize((384, 384), Image.Resampling.NEAREST)),
                "pixels": list(pixels.get_flattened_data() if hasattr(pixels, "get_flattened_data") else pixels.getdata())}

    name = hashlib.sha256(url.encode()).hexdigest() + ".json"
    target = Path(cache) / "art-v3" / name
    errors = (OSError, ValueError, KeyError, TypeError, AttributeError, SyntaxError)
    try:
        payload = json.loads(target.read_text())
        if payload["version"] != 4:
            raise ValueError("Старая версия обложки")
        validate(payload)
        if payload.get("fit") is not None:
            validate(payload["fit"])
        return payload
    except FileNotFoundError:
        # v2 caches contain an already square PNG, which can be reused.
        previous = Path(cache) / "art-v2" / name
        try:
            source = decode_png(json.loads(previous.read_text())["png"])
        except errors:
            source = None
    except errors:
        source = None

    if source is None:
        # Keep the thumbnail shape when requesting a higher resolution.
        def enlarge(match):
            width, height = map(int, match.groups())
            longest = max(width, height)
            if not 0 < longest < 320:
                return match[0]
            return f"=w{max(1, round(width * 320 / longest))}-h{max(1, round(height * 320 / longest))}"

        image_url = re.sub(r"=w(\d+)-h(\d+)(?=-|$)", enlarge, url)
        response = requests.get(image_url, timeout=8)
        if not response.ok and image_url != url:
            response = requests.get(url, timeout=8)
        response.raise_for_status()
        with Image.open(BytesIO(response.content)) as image:
            source = image.convert("RGB")

    size = (320, 320)
    payload = {"version": 4, **render(ImageOps.fit(source, size, Image.Resampling.LANCZOS))}
    if source.width != source.height:
        payload["fit"] = render(ImageOps.pad(
            source, size, Image.Resampling.LANCZOS, color=(14, 12, 18)
        ))
    target.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(mode="w", dir=target.parent, suffix=".tmp", delete=False) as tmp:
        temporary = Path(tmp.name)
        try:
            json.dump(payload, tmp, separators=(",", ":"))
            tmp.close()
            temporary.replace(target)
        finally:
            temporary.unlink(missing_ok=True)
    return payload


class SessionError(Exception):
    pass


def firefox_api():
    from yt_dlp.cookies import extract_cookies_from_browser
    from ytmusicapi.helpers import get_authorization, initialize_headers, sapisid_from_cookie

    origin = "https://music.youtube.com"
    try:
        jar = extract_cookies_from_browser("firefox", container="none")
        cookie = jar.get_cookie_header(origin + "/youtubei/v1/")
    except (FileNotFoundError, PermissionError, OSError):
        raise SessionError("Не удалось открыть профиль Firefox.") from None
    try:
        signature = sapisid_from_cookie(cookie or "")
    except (KeyError, IndexError):
        raise SessionError("Откройте YouTube Music в обычной вкладке Firefox и войдите в аккаунт.") from None
    headers = initialize_headers()
    headers.update({"cookie": cookie, "authorization": get_authorization(signature + " " + origin),
                    "x-origin": origin, "x-goog-authuser": "0"})
    # All catalog calls are reads, including YouTube Music's POST endpoints.
    session = requests.Session()
    session.request = partial(session.request, timeout=(4, 6))
    retry = Retry(total=1, allowed_methods={"GET", "POST"},
                  status_forcelist=(502, 503, 504), respect_retry_after_header=False,
                  raise_on_status=False)
    session.mount(origin + "/", HTTPAdapter(max_retries=retry))
    session.hooks["response"].append(lambda response, **_: response.raise_for_status())
    return YTMusic(auth=dict(headers), language="en", requests_session=session)


def home_shelves(api):
    # Keep the carousel strapline, which the public get_home method omits.
    from ytmusicapi.continuations import get_continuations
    from ytmusicapi.navigation import CAROUSEL_STRAPLINE, SECTION_LIST, SINGLE_COLUMN_TAB, nav
    from ytmusicapi.parsers.browsing import parse_mixed_content

    body = {"browseId": "FEmusic_home"}

    def parse_rows(rows):
        result = []
        for row in rows:
            shelf, = parse_mixed_content([row]) or [None]
            if not shelf or not isinstance(shelf.get("contents"), list):
                continue
            header = next(iter(row.values()), {})
            strapline = nav(header, [*CAROUSEL_STRAPLINE, "text"], True) or ""
            result.append((shelf, strapline))
        return result

    response = api._send_request("browse", body)
    items = parse_rows(nav(response, SINGLE_COLUMN_TAB + SECTION_LIST))
    sections = nav(response, [*SINGLE_COLUMN_TAB, "sectionListRenderer"])
    if "continuations" in sections and len(items) < 16:
        items.extend(get_continuations(sections, "sectionListContinuation", 16 - len(items),
                                       lambda params: api._send_request("browse", body, params), parse_rows))

    recent, mixes, recommendations, suggested_playlists = [], [], [], []
    for shelf, strapline in items:
        title = shelf["title"] or ""
        source = [entry for raw in shelf["contents"] if isinstance(raw, dict)
                  if (entry := item(raw)) and entry["kind"] != "song"]
        playlists = [entry for entry in source if entry["kind"] == "playlist"]
        if title.casefold() == "listen again":
            recent.extend(playlists)
        mixes.extend(entry for entry in playlists if entry["id"].removeprefix("VL").startswith("RDTMAK")
                     or entry["title"].casefold() in {"discover mix", "replay mix", "my supermix"})
        if not source or title.casefold() in {"listen again", "mixed for you", "your daily discover"}:
            continue
        if "similar to" in strapline.casefold():
            title = f"Похоже на {title}"
        else:
            suggested_playlists.extend(entry for entry in playlists if not entry["id"].removeprefix("VL").startswith("RDTMAK"))
        recommendations.append({"title": title, "items": unique_entries(source)})
    mixes = unique_entries(mixes)
    mixes.sort(key=lambda entry: {"discover mix": 0, "replay mix": 1}.get(entry["title"].casefold(), 2))
    suggested_playlists = unique_entries(suggested_playlists)
    similar = [shelf for shelf in recommendations if shelf["title"].startswith("Похоже на ")]
    other = [shelf for shelf in recommendations if not shelf["title"].startswith("Похоже на ")]
    random_shelf = [{"title": "Случайные подборки", "items": random.sample(
        suggested_playlists, min(12, len(suggested_playlists)))}] if suggested_playlists else []
    return [{"title": "Недавние и Liked Music", "items": unique_entries(recent)},
            {"title": "Миксы YouTube Music", "items": mixes}, *similar, *random_shelf, *other]


def unique_entries(entries):
    return list({(entry["kind"], entry["id"].removeprefix("VL")): entry for entry in reversed(entries)}.values())[::-1]


def dispatch(req):
    op, key = req["op"], req["key"]
    if op == "cover":
        return artwork(key, req["filter"])
    api = firefox_api() if req.get("firefox") else YTMusic(language="en")
    if op == "login":
        try:
            return [api.get_account_info()["accountName"]]
        except (KeyError, IndexError):
            raise SessionError("YouTube Music не вернул активный аккаунт Firefox.") from None
    if op == "search" and ("://" in key or key.startswith("music.youtube.com/")):
        u = urlparse(key if "://" in key else "https://" + key)
        if u.hostname != "music.youtube.com":
            raise SessionError("Поддерживаются ссылки music.youtube.com")
        params = parse_qs(u.query)
        if "v" in params:
            v = params["v"][0]
            if not re.fullmatch(r"[\w-]{11}", v, re.ASCII):
                raise ValueError("Некорректный ID записи")
            d = api.get_song(v)["videoDetails"]
            return [item(dict(videoId=v, title=d["title"], artists=[dict(name=d["author"], id=d.get("channelId"))],
                              lengthSeconds=d.get("lengthSeconds"), thumbnails=d.get("thumbnail", {}).get("thumbnails")), "song")]
        if "list" in params:
            key, op = params["list"][0], "playlist"
        else:
            key = u.path.rstrip("/").rsplit("/", 1)[-1]
            op = "artist" if key.startswith("UC") else "album" if key.startswith("MPRE") else "playlist"
    if op == "search":
        return [item(r) for r in api.search(key, filter=req["filter"], limit=32)]
    if op == "home":
        return home_shelves(api)
    if op == "library":
        return [item(row, "playlist") for row in api.get_library_playlists(limit=None)]
    if op == "artist":
        data = api.get_artist(key)
        rows = [item(r, "song", {"artists": [{"name": data.get("name"), "id": key}]}) for r in (data.get("songs") or {}).get("results", [])]
        return rows + [item(r, "album") for section in ("albums", "singles") for r in (data.get(section) or {}).get("results", [])]
    if op == "album":
        if key.startswith("OLAK"):
            key = api.get_album_browse_id(key)
        if not key or not key.startswith("MPRE"):
            raise SessionError("YouTube Music не предоставил ссылку на альбом.")
        data = api.get_album(key)
    else:
        data = api.get_playlist(key.removeprefix("VL"), limit=None)
    return [item(r, "song", data) for r in data["tracks"]]


def firefox_error(exc):
    if isinstance(exc, requests.exceptions.ProxyError):
        return "Не удалось подключиться к YouTube Music через прокси."
    if isinstance(exc, requests.exceptions.Timeout):
        return "YouTube Music не ответил вовремя. Повторите запрос."
    if isinstance(exc, requests.exceptions.HTTPError) and exc.response is not None:
        status = exc.response.status_code
        if status in (401, 403):
            return f"YouTube Music отклонил запрос с сессией Firefox (HTTP {status})."
        if status == 407:
            return "Прокси требует авторизацию (HTTP 407)."
        return f"YouTube Music вернул HTTP {status}."
    if isinstance(exc, requests.exceptions.ConnectionError):
        return "Не удалось установить соединение с YouTube Music."
    if isinstance(exc, YTMusicUserError):
        return "YouTube Music отклонил параметры запроса каталога."
    if isinstance(exc, (json.JSONDecodeError, KeyError, TypeError, IndexError)):
        return "YouTube Music вернул неожиданный ответ."
    return f"Ошибка каталога с сессией Firefox ({type(exc).__name__})."


def main():
    req = {}
    try:
        req = json.load(sys.stdin)
        if req["v"] != 1:
            raise ValueError("Версия протокола")
        result = dispatch(req)
        rows = result if req["op"] == "cover" else [entry for entry in result if entry]
        print(json.dumps(dict(v=1, rows=rows), separators=(",", ":")))
    except Exception as exc:
        if isinstance(exc, SessionError):
            message = str(exc)
        elif req.get("firefox"):
            message = firefox_error(exc)
        else:
            message = f"{type(exc).__name__}: {str(exc)[:260]}"
        print(json.dumps(dict(v=1, error=message)))


if __name__ == "__main__":
    main()
