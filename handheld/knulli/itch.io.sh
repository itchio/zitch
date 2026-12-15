#!/bin/bash
# zitch on Knulli, as a Ports entry: EmulationStation lists this script
# from roms/ports and runs it through emulatorlauncher, which sets
# SDL_GAMECONTROLLERCONFIG for the pad. The app folder sits beside it.

APP_DIR="$(cd "$(dirname "$0")" && pwd)/zitch"
cd "$APP_DIR" || exit 1

# Nobody sees the output on the device; the log goes here.
exec >"$APP_DIR/zitch.log" 2>&1

# Config (login, butler's database) and the cover cache live under the
# firmware's home, which a redeploy of the app folder leaves alone.
HOME="/userdata/system"
XDG_CONFIG_HOME="$HOME/.config"
XDG_CACHE_HOME="$HOME/.cache"
export HOME XDG_CONFIG_HOME XDG_CACHE_HOME

# Games install to a folder the file manager and the network share show.
# Not under roms/ports: the menu would list a game's own .sh files.
export ZITCH_INSTALL_DIR="/userdata/itch-games"

# Add the picture and description to the menu entry, on the first run only
# so the user's own edits stay. EmulationStation merges them into the
# gamelist.xml it keeps for all of Ports.
if [ ! -f "$APP_DIR/.listed" ]; then
    curl -sf -m 10 -o /dev/null --data-binary @"$APP_DIR/gamelist.xml" \
        http://localhost:1234/addgames/ports && touch "$APP_DIR/.listed" &
fi

# Name the pad's buttons by their labels, as the prompts are.
# emulatorlauncher's map is by position, so on these Nintendo-labelled
# boards SDL's A is the button labelled B; swap each pair.
SDL_GAMECONTROLLERCONFIG=$(printf %s "$SDL_GAMECONTROLLERCONFIG" | sed \
    -e 's/,a:/,@:/; s/,b:/,a:/; s/,@:/,b:/' \
    -e 's/,x:/,@:/; s/,y:/,x:/; s/,@:/,y:/')
export SDL_GAMECONTROLLERCONFIG

# Extra flags for development, e.g. a screenshot script; one line, no quotes.
ARGS=""
[ -f "$APP_DIR/args" ] && ARGS=$(cat "$APP_DIR/args")

# shellcheck disable=SC2086
./zitch --fullscreen --low-spec --butler "$APP_DIR/butler" $ARGS
