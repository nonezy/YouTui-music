# YouTui-music

**English** · [Русский](README.md) · [Release notes](https://github.com/nonezy/YouTui-music/releases)

YouTui-music is a Linux terminal player for YouTube Music. Browse the catalog, manage a local queue and playlists, and play or download tracks. The interface supports English and Russian. Sign in through Firefox or a cookie file to load your account playlists, or use guest mode for the public catalog.

## Install and update on Linux

Run the installer with `curl`.

```sh
curl -fsSL https://raw.githubusercontent.com/nonezy/YouTui-music/main/install.sh | sh
```

The installer builds the player from source and installs its Python dependencies in a dedicated environment. On Arch Linux and CachyOS, Debian and Ubuntu, and Fedora, it installs missing system packages through Pacman, APT, or DNF. System package installation may prompt for `sudo`. The installer can also set up Rust and Deno in the user directory.

Launch the player from a terminal or select **YouTui-music** in your application menu.

```sh
youtui
```

If your shell cannot find the command, run `~/.local/bin/youtui` or add `~/.local/bin` to `PATH`. The **YouTui-music** desktop entry opens its own terminal. It is installed at `~/.local/share/applications/youtui-music.desktop` by default, or under `$XDG_DATA_HOME/applications`.

The player checks GitHub releases at startup. Press `s` and select **Check for updates** to check again. Run the same installer to update the player while keeping your library and settings. For a specific version, use the command in its [release notes](https://github.com/nonezy/YouTui-music/releases).

For a copy installed through `install.sh`, select **Install update** in Settings and confirm in the terminal that opens. Restart `youtui` when installation finishes.

**Update launcher** refreshes the `youtui` command and desktop entry from `main`. In version 0.2.3, it also opens a terminal that offers to install the new release.

## Build from source

Use Rust and Cargo 1.89 or later, a C compiler, Python 3.10 or later with `venv`, mpv, and GNU coreutils. Deno supports YouTube extraction and FFmpeg handles MP3 conversion. From the repository directory, set up the Python environment and run the player.

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
PATH="$PWD/.venv/bin:$PATH" cargo run --release --locked
```

SQLite is bundled with the build. The catalog uses the Python interpreter in `.venv`. To run the binary with another environment, set `MUSIC_UI_PYTHON` to the absolute path of that environment's Python interpreter.

### Violet player

Press `p` to expand the player with its large cover and queue. In either view, drag the timeline to seek or drag the volume slider to change the level during playback. The audio spectrum fits below the artwork or above the queue. The menus show the same frequency bands as dim background bars. You can toggle **Music-reactive background** in Settings during playback.

For the fastest response, install the PipeWire utilities `pw-dump` and `pw-cat`. The player reads audio from its own mpv stream. If direct capture is unavailable, the player tries a PipeWire-enabled build of CAVA.

Playing a playlist replaces the queue. Starting from a track within a playlist queues the tracks that follow it. Choosing a single song from search, history, or downloads starts a new queue with that song. Selecting an upcoming track skips the entries before it. **Queue all** appends to the current queue. When the queue runs out, the player requests similar tracks from YouTube Music.

On the first launch after this update, the player checks the saved queue for repeated playlist batches left by older versions. If it repairs the queue, the original record stays in the `queue_migration_backup` table in the same `library.sqlite` database.

After setting up `.venv`, run `./preview-violet.sh`. It builds the current branch and opens it with its own library, settings, and cache under `${XDG_STATE_HOME:-$HOME/.local/state}/youtui-violet-preview`.

## Language and account

Press `s` to open Settings. Select **Language** (**Язык** in Russian) to switch languages. The interface updates immediately and remembers your choice.

Open **Account** (**Аккаунт** in Russian) in Settings to choose a sign-in method.

- **Sign in with Firefox.** Sign in to YouTube Music in a regular Firefox tab first. The importer uses the profile with the most recently modified cookie database and reads the default session outside Firefox containers.
- **Open a cookie file.** Enter the absolute path to a Netscape-format cookie export, commonly named `cookies.txt`. You can use an export from another browser. The player reads the YouTube session from that file and saves its path in settings.
- **Guest mode.** Search and browse the public catalog.

The player verifies the session with YouTube Music before switching accounts. It uses the session for catalog requests, stream resolution, and downloads. Account playlists appear in **Library** after sign-in. Press `i` in Library to refresh them. Local playlists and reactions live in the local library.

## Controls

| Key | Action |
| --- | --- |
| `1`–`4` | Open Home, Search, Library, or Downloads |
| `/`, Enter | Enter a title, artist, or `music.youtube.com` link and search |
| `f` | Cycle the search filter |
| Tab, Shift+Tab | Move focus between controls |
| Arrow keys, Enter | Select and open a track, album, artist, or playlist |
| Space, `n`, `b` | Pause or resume, skip forward, or go back. After the first three seconds, `b` restarts the current track |
| Left or Right on the seek bar | Seek ten seconds. Click the bar to jump to a position |
| Mouse wheel over the volume slider | Adjust volume by one percentage point |
| `+` or `=`, `-` | Raise or lower volume by five percentage points |
| `p` | Expand or collapse the player and queue |
| `e`, `J`, `K`, `x` | Enqueue the selected track, move a queue entry down or up, or remove it |
| `w` | Open Discover Mix or Replay Mix when available |
| `i` in Library | Refresh YouTube Music account playlists |
| `l`, `u` | Toggle like or dislike |
| `c`, `r` in Library | Create or rename a local playlist |
| `a`, Space, Enter | Open the playlist picker, mark playlists, and add the track. Enter adds to the highlighted playlist when none are marked |
| `x` in a local playlist | Remove the selected track |
| `d` | Download the track using the folder and format in Settings |
| `x`, `r` in Downloads | Cancel a job or retry a failed job. Enter plays a completed download |
| `r` on Home, Search, or a catalog page | Repeat the request |
| `g` | Switch the expanded cover between HD and 96×96 Pixelation |
| `s`, `?`, Esc, `q` | Open Settings, open help, go back, or quit |

Buttons and lists also support the mouse. Settings → **Audio output** lists the devices available to mpv. In Kitty, the player uses the graphics protocol for thumbnails and HD covers. Other terminals display covers using colored half blocks. The [icon assets](assets/icons) include SVG sources and the script that renders PNGs for Kitty. [Kitty graphics protocol](https://sw.kovidgoyal.net/kitty/graphics-protocol/) · [Icon license](assets/icons/LICENSE)

## Proxy and playback logs

Press `s` and open **Proxy**. Enable it, choose HTTP, HTTPS, SOCKS5, or SOCKS5h, enter an IPv4 or IPv6 address and a port, and select **Save**. The saved route takes effect on the next launch for catalog requests, covers, stream resolution, mpv playback, and downloads.

The default route follows your system and proxy environment variables. `MUSIC_UI_PROXY` overrides the saved route for the current launch. An empty value selects the system route.

```sh
MUSIC_UI_PROXY=http://127.0.0.1:8080 youtui
```

SOCKS5h resolves hostnames through the proxy. The Python dependencies from `requirements.txt` provide SOCKS support for the catalog. For proxied audio playback, use an mpv build with the libcurl network backend. [mpv network backend](https://mpv.io/manual/stable/#network-backend-libcurl)

Stream URLs are cached in memory by track and session. A signed URL expires from the cache one minute before its deadline. URLs without a deadline stay cached for up to 15 minutes. After an mpv playback error, the player retries the current track up to three times with short delays. For streams, each retry resolves a fresh URL through the same route and restores the playback position. Selecting another track cancels a pending retry.

Playback stages and error categories are logged to `${XDG_STATE_HOME:-$HOME/.local/state}/music-ui/playback.log`. Look for `yt-dlp` to check stream resolution and `mpv` to check playback.

## Local data

| Data | Default location |
| --- | --- |
| Queue, last track, reactions, history, playlists, and download jobs | `~/.local/share/music-ui/library.sqlite` |
| Download settings, cover mode, language, proxy, and session settings | `~/.config/music-ui/settings.json` |
| Cover cache | `~/.cache/music-ui/` |
| Downloaded audio | `~/.local/share/music-ui/audio` |

The player follows `XDG_DATA_HOME`, `XDG_CONFIG_HOME`, and `XDG_CACHE_HOME` when set. It checks for a completed local audio file before resolving a stream. The original download format saves the best available separate audio track. MP3 mode converts it with FFmpeg.

## Development checks

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
.venv/bin/python -m unittest discover -s tests
cargo build --release --locked
```

Once Cargo dependencies are cached, run `cargo test --offline --locked` to test without network access.
