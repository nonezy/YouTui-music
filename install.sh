#!/bin/sh
set -eu

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

cleanup() {
    [ -z "$work_dir" ] || rm -rf -- "$work_dir"
    [ -z "$launcher_stage" ] || rm -rf -- "$launcher_stage"
    [ -z "$desktop_stage" ] || rm -f -- "$desktop_stage"
    if [ "$keep_release" = 0 ] && [ -n "$release_dir" ]; then
        rm -rf -- "$release_dir"
    fi
}

install_player() {
    for dependency in curl tar cargo cc python3 mpv timeout; do
        command -v "$dependency" >/dev/null 2>&1 || fail "Установите $dependency и повторите запуск."
    done

    case ${HOME:-} in
        /*) ;;
        *) fail 'Переменная HOME должна указывать на абсолютный путь.' ;;
    esac
    case ${XDG_DATA_HOME:-} in
        /*) data_dir=$XDG_DATA_HOME ;;
        *) data_dir=$HOME/.local/share ;;
    esac

    bin_dir=$HOME/.local/bin
    apps_dir=$data_dir/applications
    releases_dir=$data_dir/youtui-music/releases
    launcher=$bin_dir/Youtui-music
    desktop_entry=$apps_dir/youtui-music.desktop

    if [ -L "$launcher" ]; then
        case $(readlink "$launcher") in
            */youtui-music/releases/install.*/launch) ;;
            *) fail "Команда $launcher уже занята." ;;
        esac
    elif [ -e "$launcher" ]; then
        fail "Команда $launcher уже занята."
    fi

    if [ -e "$desktop_entry" ] || [ -L "$desktop_entry" ]; then
        if [ -L "$desktop_entry" ] || [ ! -f "$desktop_entry" ] ||
            ! grep -Fxq 'X-YouTuiMusic-Installer=true' "$desktop_entry"; then
            fail "Файл $desktop_entry уже существует."
        fi
    fi

    work_dir=
    release_dir=
    launcher_stage=
    desktop_stage=
    keep_release=0
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM

    mkdir -p "$bin_dir" "$apps_dir" "$releases_dir"
    work_dir=$(mktemp -d)
    work_dir=$(CDPATH= cd -P "$work_dir" && pwd -P)
    release_dir=$(mktemp -d "$releases_dir/install.XXXXXXXX")
    source_dir=$work_dir/source
    archive=$work_dir/source.tar.gz
    mkdir "$source_dir"

    printf '%s\n' 'Загружаем исходники YouTui-music…'
    curl --proto '=https' --tlsv1.2 -fsSL --retry 2 --output "$archive" \
        https://codeload.github.com/nonezy/YouTui-music/tar.gz/refs/heads/main
    tar -xzf "$archive" --strip-components=1 -C "$source_dir"

    printf '%s\n' 'Создаём окружение Python…'
    python3 -m venv "$release_dir/venv" || fail 'Установите поддержку venv для Python 3 и повторите запуск.'
    "$release_dir/venv/bin/python" -m pip --disable-pip-version-check install -r "$source_dir/requirements.txt"

    printf '%s\n' 'Собираем плеер…'
    (cd "$source_dir" && cargo build --release --locked --target-dir "$work_dir/target")
    install -m 755 "$work_dir/target/release/music-ui" "$release_dir/music-ui"

    cat >"$release_dir/launch" <<'LAUNCHER'
#!/bin/sh
set -eu
launcher_path=$(readlink -f -- "$0")
release_dir=${launcher_path%/*}
PATH="$release_dir/venv/bin:${PATH:-/usr/bin:/bin}"
MUSIC_UI_PYTHON=${MUSIC_UI_PYTHON:-$release_dir/venv/bin/python}
export PATH MUSIC_UI_PYTHON
exec "$release_dir/music-ui" "$@"
LAUNCHER
    chmod 755 "$release_dir/launch"

    launcher_stage=$(mktemp -d "$bin_dir/.youtui-launch.XXXXXXXX")
    desktop_stage=$(mktemp "$apps_dir/.youtui-desktop.XXXXXXXX")
    ln -s "$release_dir/launch" "$launcher_stage/Youtui-music"
    python3 - "$launcher" >"$desktop_stage" <<'DESKTOP'
import sys

launcher = sys.argv[1]
if any(character in launcher for character in "\r\n"):
    sys.exit("Путь к команде не должен содержать перевод строки.")

# Exec quoting is applied after the desktop entry's own escaping.
launcher = launcher.replace("%", "%%")
quoted = "".join("\\" + character if character in '"`$\\' else character for character in launcher)
quoted = quoted.replace("\\", "\\\\")
print("[Desktop Entry]")
print("Type=Application")
print("Name=YouTui-music")
print("Comment=Терминальный плеер YouTube Music")
print(f'Exec="{quoted}"')
print("Icon=multimedia-player")
print("Terminal=true")
print("Categories=AudioVideo;Audio;Player;")
print("X-YouTuiMusic-Installer=true")
DESKTOP
    chmod 644 "$desktop_stage"

    # Previous releases remain available to instances already running.
    keep_release=1
    if ! mv -fT "$launcher_stage/Youtui-music" "$launcher"; then
        keep_release=0
        fail "Не удалось создать команду $launcher."
    fi
    mv -fT "$desktop_stage" "$desktop_entry"

    printf 'Команда установлена в %s\nЯрлык установлен в %s\n' "$launcher" "$desktop_entry"
    case :${PATH:-}: in
        *":$bin_dir:"*) printf '%s\n' 'Запустите плеер командой Youtui-music.' ;;
        *) printf 'Для запуска по имени добавьте %s в PATH.\n' "$bin_dir" ;;
    esac
}

install_player
