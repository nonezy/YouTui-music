#!/usr/bin/env bash
set -euo pipefail

worktree=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
profile=${XDG_STATE_HOME:-"$HOME/.local/state"}/youtui-violet-preview
binary=$worktree/target/release/music-ui

export XDG_CONFIG_HOME=$profile/config
export XDG_DATA_HOME=$profile/data
export XDG_CACHE_HOME=$profile/cache
export XDG_STATE_HOME=$profile/state

if [[ -z ${MUSIC_UI_PYTHON:-} ]]; then
    for catalog_python in "$worktree/.venv/bin/python" "${worktree%/*}/music-ui/.venv/bin/python"; do
        if [[ -x $catalog_python ]]; then
            export MUSIC_UI_PYTHON=$catalog_python
            break
        fi
    done
fi

cargo build --release --locked --manifest-path "$worktree/Cargo.toml" --target-dir "$worktree/target"
exec "$binary"
