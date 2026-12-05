#!/bin/sh
# YOUTUI_LAUNCHER_ONLY=1
set -eu

fail() {
    fail_with_status 1 "$@"
}

fail_with_status() {
    status=$1
    shift
    printf '%s\n' "$*" >&2
    exit "$status"
}

cleanup() {
    [ -z "$work_dir" ] || rm -rf -- "$work_dir"
    [ -z "$launcher_stage" ] || rm -rf -- "$launcher_stage"
    [ -z "$launcher_script_stage" ] || rm -f -- "$launcher_script_stage"
    [ -z "$desktop_stage" ] || rm -f -- "$desktop_stage"
    [ -z "$deno_stage" ] || rm -f -- "$deno_stage"
    if [ "$keep_release" = 0 ] && [ -n "$release_dir" ]; then
        rm -rf -- "$release_dir"
    fi
}

have() {
    command -v "$1" >/dev/null 2>&1
}

have_desktop_terminal() {
    for terminal in xdg-terminal-exec kitty foot alacritty konsole gnome-terminal x-terminal-emulator xterm; do
        if have "$terminal"; then
            return 0
        fi
    done
    return 1
}

managed_launcher() {
    [ -L "$1" ] || return 1
    case $(readlink "$1") in
        */youtui-music/releases/install.*/launch) return 0 ;;
    esac
    return 1
}

compiler_ready() {
    printf '#include <sys/types.h>\nint main(void) { return 0; }\n' |
        cc -x c - -o /dev/null >/dev/null 2>&1
}

find_python() {
    for python_candidate in python3 /usr/bin/python3; do
        if "$python_candidate" -c 'import sys, venv, ensurepip; sys.exit(sys.version_info < (3, 10))' >/dev/null 2>&1; then
            command -v "$python_candidate"
            return
        fi
    done
    return 1
}

version_at_least() {
    version_number=${1%% *}
    version_major=${version_number%%.*}
    version_minor=${version_number#*.}
    version_minor=${version_minor%%.*}
    case "$version_major" in
        ''|*[!0-9]*) return 1 ;;
    esac
    case "$version_minor" in
        ''|*[!0-9]*) return 1 ;;
    esac
    [ "$version_major" -gt "$2" ] ||
        { [ "$version_major" -eq "$2" ] && [ "$version_minor" -ge "$3" ]; }
}

rust_ready() {
    rust_version=$(rustc --version 2>/dev/null) || return 1
    version_at_least "${rust_version#rustc }" 1 89 || return 1
    cargo_version=$(cargo --version 2>/dev/null) || return 1
    version_at_least "${cargo_version#cargo }" 1 89
}

deno_ready() {
    deno_version=$("$1" --version 2>/dev/null) || return 1
    version_at_least "${deno_version#deno }" 2 3
}

as_root() {
    # Keep package commands from reading the installer script sent to sh.
    # sudo reads passwords from the controlling terminal.
    if [ "$(id -u)" -eq 0 ]; then
        "$@" </dev/null
    else
        have sudo || fail 'Для установки системных зависимостей нужен sudo.'
        sudo "$@" </dev/null
    fi
}

install_system_dependencies() {
    package_manager=
    if have pacman; then
        package_manager=pacman
    elif have apt-get; then
        package_manager=apt
    elif have dnf; then
        package_manager=dnf
    fi

    set --
    have curl || set -- "$@" curl
    have tar || set -- "$@" tar
    have gzip || set -- "$@" gzip
    have mpv || set -- "$@" mpv
    if [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ] && ! have_desktop_terminal; then
        set -- "$@" kitty
    fi
    for utility in timeout mktemp install readlink; do
        if ! have "$utility"; then
            set -- "$@" coreutils
            break
        fi
    done
    if ! have ffmpeg; then
        if [ "$package_manager" = dnf ]; then
            set -- "$@" ffmpeg-free
        else
            set -- "$@" ffmpeg
        fi
    fi
    if ! compiler_ready; then
        case "$package_manager" in
            apt) set -- "$@" build-essential ;;
            dnf) set -- "$@" gcc glibc-devel ;;
            *) set -- "$@" gcc ;;
        esac
    fi
    if ! find_python >/dev/null; then
        case "$package_manager" in
            pacman) set -- "$@" python ;;
            apt) set -- "$@" python3 python3-venv ;;
            *) set -- "$@" python3 python3-pip ;;
        esac
    fi
    if [ "$package_manager" = pacman ] && ! deno_ready deno && ! deno_ready "$managed_deno"; then
        set -- "$@" deno
    fi

    [ "$#" -gt 0 ] || return 0
    printf 'Устанавливаем системные зависимости: %s\n' "$*"
    case "$package_manager" in
        pacman) as_root pacman -S --needed --noconfirm "$@" ;;
        apt)
            as_root apt-get update
            as_root apt-get install -y --no-install-recommends "$@"
            ;;
        dnf) as_root dnf install -y "$@" ;;
        *) fail 'Автоматическая установка системных пакетов поддерживает Pacman, APT и DNF.' ;;
    esac
}

prepare_rust() {
    rust_ready && return 0
    CARGO_HOME=$tools_dir/cargo
    RUSTUP_HOME=$tools_dir/rustup
    RUSTUP_TOOLCHAIN=stable
    PATH="$CARGO_HOME/bin:$PATH"
    export CARGO_HOME RUSTUP_HOME RUSTUP_TOOLCHAIN PATH
    rust_ready && return 0

    printf '%s\n' 'Устанавливаем Rust через Rustup в каталог YouTui-music…'
    curl --proto '=https' --tlsv1.2 -fsSL --retry 2 --output "$work_dir/rustup-init.sh" https://sh.rustup.rs
    sh "$work_dir/rustup-init.sh" -y --profile minimal --default-toolchain stable --no-modify-path </dev/null
    rust_ready || fail 'Для сборки нужны Rust 1.89 или новее и Cargo.'
}

prepare_deno() {
    deno_ready deno && return 0
    if ! deno_ready "$managed_deno"; then
        case $(uname -m) in
            x86_64) deno_target=x86_64-unknown-linux-gnu ;;
            aarch64) deno_target=aarch64-unknown-linux-gnu ;;
            *) fail 'На этой архитектуре установите Deno 2.3 или новее из системного репозитория.' ;;
        esac
        printf '%s\n' 'Устанавливаем Deno в каталог YouTui-music…'
        curl --proto '=https' --tlsv1.2 -fsSL --retry 2 --output "$work_dir/deno.zip" \
            "https://github.com/denoland/deno/releases/latest/download/deno-$deno_target.zip"
        "$python" - "$work_dir/deno.zip" "$work_dir/deno" <<'DENO'
import shutil
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1]) as archive, archive.open("deno") as binary:
    with open(sys.argv[2], "wb") as target:
        shutil.copyfileobj(binary, target)
DENO
        mkdir -p "$tools_dir"
        deno_stage=$(mktemp "$tools_dir/.deno.XXXXXXXX")
        install -m 755 "$work_dir/deno" "$deno_stage"
        deno_ready "$deno_stage" || fail 'Для работы с YouTube нужен Deno 2.3 или новее.'
        mv -fT "$deno_stage" "$managed_deno"
    fi
    ln -s "$managed_deno" "$release_dir/venv/bin/deno"
}

prepare_paths() {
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
    tools_dir=$data_dir/youtui-music/tools
    managed_deno=$tools_dir/deno
    launcher=$bin_dir/youtui
    legacy_launcher=$bin_dir/Youtui-music
    desktop_entry=$apps_dir/youtui-music.desktop
}

check_entry_points() {
    if { [ -e "$launcher" ] || [ -L "$launcher" ]; } && ! managed_launcher "$launcher"; then
        fail_with_status "${1:-1}" "Команда $launcher уже занята."
    fi

    if [ -e "$desktop_entry" ] || [ -L "$desktop_entry" ]; then
        if [ -L "$desktop_entry" ] || [ ! -f "$desktop_entry" ] ||
            ! grep -Fxq 'X-YouTuiMusic-Installer=true' "$desktop_entry"; then
            fail_with_status "${1:-1}" "Файл $desktop_entry уже существует."
        fi
    fi
}

prepare_cleanup() {
    work_dir=
    release_dir=
    launcher_stage=
    launcher_script_stage=
    desktop_stage=
    deno_stage=
    keep_release=1
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
}

write_launcher() {
    cat >"$1" <<'LAUNCHER'
#!/bin/sh
set -eu
launcher_path=$(readlink -f -- "$0")
release_dir=${launcher_path%/*}

open_terminal() {
    for terminal in xdg-terminal-exec kitty foot alacritty konsole gnome-terminal x-terminal-emulator xterm; do
        command -v "$terminal" >/dev/null 2>&1 || continue
        case "$terminal" in
            xdg-terminal-exec|gnome-terminal) "$terminal" -- "$@" ;;
            kitty) "$terminal" --class youtui-music -- "$@" ;;
            foot) "$terminal" "$@" ;;
            *) "$terminal" -e "$@" ;;
        esac && return 0
    done
    printf '%s\n' 'YouTui-music: could not open a terminal.' >&2
    return 1
}

github() {
    curl --disable --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL \
        --connect-timeout 5 --max-time 30 --max-filesize 1048576 "$@"
}

offer_upgrade() {
    tag=${1:-}
    if [ -z "$tag" ]; then
        # v0.2.3 opens this terminal without a tag.
        tag=$(github https://api.github.com/repos/nonezy/YouTui-music/releases/latest |
            "$release_dir/venv/bin/python" -c '
import json, re, sys
tag = json.load(sys.stdin)["tag_name"]
if re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag) is None:
    sys.exit(1)
if tuple(map(int, tag[1:].split("."))) > (0, 2, 3):
    print(tag)
') || return 1
        if [ -z "$tag" ]; then
            printf '%s\n' 'No newer release / Нет новой версии.'
            return 0
        fi
    fi
    printf '%s\n' "$tag" | grep -Eq '^v(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}$' || return 1

    printf 'Install YouTui-music %s? / Установить YouTui-music %s? [y/N] ' "$tag" "$tag"
    IFS= read -r answer || return 0
    case "$answer" in
        y|Y|yes|YES|д|Д|да|Да) ;;
        *) return 0 ;;
    esac

    script=$(mktemp) || return 1
    trap 'rm -f -- "$script"' EXIT
    github --output "$script" \
        "https://raw.githubusercontent.com/nonezy/YouTui-music/$tag/install.sh" || return 1
    YOUTUI_REF=$tag sh "$script" || return 1
    printf '\n%s\n' 'Update installed. Restart youtui. / Обновление установлено. Перезапустите youtui.'
}

if [ "${1:-}" = --desktop ]; then
    shift
    open_terminal "$launcher_path" --desktop-session "$@"
    exit
fi

if [ "${1:-}" = --desktop-upgrade ]; then
    shift
    open_terminal "$launcher_path" --upgrade-session "$@"
    exit
fi

if [ "${1:-}" = --upgrade-session ]; then
    [ -t 0 ] || exit 1
    shift
    if ! offer_upgrade "$@"; then
        printf '\n%s\n' 'Update failed. / Не удалось установить обновление.' >&2
    fi
    printf '\n%s' 'Press Enter to close / Нажмите Enter, чтобы закрыть окно. '
    IFS= read -r ignored || :
    exit 0
fi

PATH="$release_dir/venv/bin:${PATH:-/usr/bin:/bin}"
MUSIC_UI_PYTHON=${MUSIC_UI_PYTHON:-$release_dir/venv/bin/python}
export PATH MUSIC_UI_PYTHON

if [ "${1:-}" = --desktop-session ]; then
    shift
    if ! "$release_dir/music-ui" "$@" && [ -t 0 ]; then
        printf '\n%s\n' 'Press Enter to close / Нажмите Enter, чтобы закрыть окно.'
        IFS= read -r ignored || :
    fi
    exit 0
fi
exec "$release_dir/music-ui" "$@"
LAUNCHER
    chmod 755 "$1"
}

stage_desktop_entry() {
    desktop_stage=$(mktemp "$apps_dir/.youtui-desktop.XXXXXXXX")
    "$python" - "$launcher" >"$desktop_stage" <<'DESKTOP'
import sys

launcher = sys.argv[1]
if any(character in launcher for character in "\r\n"):
    sys.exit("Путь к команде не должен содержать перевод строки.")

# GIO validates the executable name before expanding Exec field codes.
command_prefix = "env " if "%" in launcher else ""
# Exec quoting is applied after the desktop entry's own escaping.
launcher = launcher.replace("%", "%%")
quoted = "".join("\\" + character if character in '"`$\\' else character for character in launcher)
quoted = quoted.replace("\\", "\\\\")
print("[Desktop Entry]")
print("Type=Application")
print("Name=YouTui-music")
print("Comment=Terminal player for YouTube Music")
print("Comment[ru]=Терминальный плеер YouTube Music")
print(f'Exec={command_prefix}"{quoted}" --desktop')
print("Icon=multimedia-player")
print("Terminal=false")
print("Categories=AudioVideo;Audio;Player;")
print("X-YouTuiMusic-Installer=true")
DESKTOP
    chmod 644 "$desktop_stage"
}

update_launcher() {
    prepare_paths
    check_entry_points 4

    installed_command=$launcher
    if [ ! -L "$launcher" ]; then
        installed_command=$legacy_launcher
    fi
    managed_launcher "$installed_command" || fail_with_status 3 'Установка YouTui-music не найдена.'
    installed_launcher=$(readlink -f -- "$installed_command") ||
        fail_with_status 3 'Не удалось определить путь к установленному лаунчеру.'
    installed_release=${installed_launcher%/*}
    release_root=$(readlink -f -- "$releases_dir") ||
        fail_with_status 3 'Не удалось определить каталог установленных версий.'
    case "${installed_release##*/}" in
        install.*) ;;
        *) fail_with_status 3 'Установленная версия YouTui-music не найдена.' ;;
    esac
    if [ "${installed_release%/*}" != "$release_root" ] ||
        [ "${installed_launcher##*/}" != launch ] ||
        [ ! -x "$installed_release/music-ui" ]; then
        fail_with_status 3 'Установленная версия YouTui-music не найдена.'
    fi
    python=$installed_release/venv/bin/python
    [ -x "$python" ] || fail_with_status 3 'Окружение Python установленного плеера не найдено.'

    prepare_cleanup
    mkdir -p "$apps_dir"
    launcher_script_stage=$(mktemp "$installed_release/.launch.XXXXXXXX")
    write_launcher "$launcher_script_stage"
    stage_desktop_entry

    check_entry_points 4
    if [ "$installed_command" = "$legacy_launcher" ] && [ ! -L "$launcher" ]; then
        ln -sT "$installed_launcher" "$launcher"
    fi
    # Rename both files so readers can keep using an already opened launcher.
    mv -fT "$launcher_script_stage" "$installed_launcher"
    mv -fT "$desktop_stage" "$desktop_entry"
    printf '%s\n' 'Launcher and desktop entry updated / Лаунчер и ярлык обновлены.'

    # v0.2.3 only has a launcher refresh action. Offer the first player update
    # when that binary invokes the installer, leaving the decision to the user.
    if [ "${YOUTUI_LAUNCHER_REFRESH_ONLY:-0}" != 1 ] &&
        [ "/proc/${PPID:-0}/exe" -ef "$installed_release/music-ui" ]; then
        nohup "$installed_launcher" --desktop-upgrade </dev/null >/dev/null 2>&1 &
    fi
}

install_player() {
    source_ref=refs/heads/main
    case ${YOUTUI_REF:-main} in
        main) ;;
        *[!v.0-9]*) fail 'YOUTUI_REF должен быть main или тегом в формате v1.2.3.' ;;
        v[0-9]*)
            printf '%s\n' "$YOUTUI_REF" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+$' ||
                fail 'YOUTUI_REF должен быть main или тегом в формате v1.2.3.'
            source_ref=refs/tags/$YOUTUI_REF
            ;;
        *) fail 'YOUTUI_REF должен быть main или тегом в формате v1.2.3.' ;;
    esac

    prepare_paths
    check_entry_points
    prepare_cleanup
    keep_release=0

    install_system_dependencies
    for dependency in curl tar gzip mpv ffmpeg timeout mktemp install readlink; do
        have "$dependency" || fail "Не удалось установить $dependency."
    done
    compiler_ready || fail 'Не удалось подготовить компилятор C и системные заголовки.'
    python=$(find_python) || fail 'Нужен Python 3.10 или новее с модулями venv и ensurepip.'

    mkdir -p "$bin_dir" "$apps_dir" "$releases_dir"
    work_dir=$(mktemp -d)
    work_dir=$(CDPATH= cd -P "$work_dir" && pwd -P)
    prepare_rust
    release_dir=$(mktemp -d "$releases_dir/install.XXXXXXXX")
    source_dir=$work_dir/source
    archive=$work_dir/source.tar.gz
    mkdir "$source_dir"

    printf '%s\n' 'Загружаем исходники YouTui-music…'
    curl --proto '=https' --tlsv1.2 -fsSL --retry 2 --output "$archive" \
        "https://codeload.github.com/nonezy/YouTui-music/tar.gz/$source_ref"
    tar -xzf "$archive" --strip-components=1 -C "$source_dir"

    printf '%s\n' 'Создаём окружение Python…'
    "$python" -m venv "$release_dir/venv"
    prepare_deno
    "$release_dir/venv/bin/python" -m pip --disable-pip-version-check install -r "$source_dir/requirements.txt"

    printf '%s\n' 'Собираем плеер…'
    (cd "$source_dir" && cargo build --release --locked --target-dir "$work_dir/target")
    install -m 755 "$work_dir/target/release/music-ui" "$release_dir/music-ui"
    write_launcher "$release_dir/launch"

    launcher_stage=$(mktemp -d "$bin_dir/.youtui-launch.XXXXXXXX")
    ln -s "$release_dir/launch" "$launcher_stage/youtui"
    stage_desktop_entry

    # Previous releases remain available to instances already running.
    check_entry_points
    keep_release=1
    if ! mv -fT "$launcher_stage/youtui" "$launcher"; then
        keep_release=0
        fail "Не удалось создать команду $launcher."
    fi
    mv -fT "$desktop_stage" "$desktop_entry"
    if managed_launcher "$legacy_launcher"; then
        ln -s "$release_dir/launch" "$launcher_stage/Youtui-music"
        mv -fT "$launcher_stage/Youtui-music" "$legacy_launcher"
    fi

    printf 'Команда установлена в %s\nЯрлык установлен в %s\n' "$launcher" "$desktop_entry"
    case :${PATH:-}: in
        *":$bin_dir:"*) printf '%s\n' 'Запустите плеер командой youtui.' ;;
        *) printf 'Для запуска по имени добавьте %s в PATH.\n' "$bin_dir" ;;
    esac
}

case "$#:${1:-}" in
    0:) install_player ;;
    1:--launcher-only) update_launcher ;;
    *) fail 'Usage: sh install.sh [--launcher-only]' ;;
esac
