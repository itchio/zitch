#!/bin/bash
# zitch on BananaOS (RG DS, RG DS Plus), as a Store app: the Store unpacks
# the folder into /data/store/apps and writes a tile that runs this
# through /usr/libexec/banana/run-store-app, which gives it the top screen
# (SDL_KMSDRM_FIRST) and HOME=/data/home.

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$APP_DIR" || exit 1

# Nobody sees the output on the device; the log goes here.
exec >"$APP_DIR/zitch.log" 2>&1

# Config (login, butler's database), the cover cache and the installed
# games live under /data/home, which a redeploy of the app folder leaves
# alone. Games go in a folder the Files app shows.
HOME="/data/home/zitch"
XDG_CONFIG_HOME="$HOME/.config"
XDG_CACHE_HOME="$HOME/.cache"
XDG_DATA_HOME="$HOME/.local/share"
export HOME XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME
export ZITCH_INSTALL_DIR="$HOME/games"
mkdir -p "$HOME"

# The RG DS pad (retrogame_joypad), as SDL_GameControllerDB has it, less
# its right stick: the handhelds have one stick, and the driver's other
# two axes follow it. The device tree puts the A label on BTN_EAST (b1)
# and B on BTN_SOUTH (b0), so this map already names buttons by their
# labels, as the prompts do.
export SDL_GAMECONTROLLERCONFIG="190000004b4800000111000000010000,retrogame_joypad,a:b1,b:b0,back:b8,dpdown:b14,dpleft:b15,dpright:b16,dpup:b13,leftshoulder:b4,leftstick:b11,lefttrigger:b6,leftx:a0,lefty:a1,rightshoulder:b5,rightstick:b12,righttrigger:b7,start:b9,x:b2,y:b3,platform:Linux,"

# Extra flags for development, e.g. a screenshot script; one line, no quotes.
ARGS=""
[ -f "$APP_DIR/args" ] && ARGS=$(cat "$APP_DIR/args")

# zitch has the bottom panel and its games the top one, so start as a port
# does, with the bottom one dark and named in /run/banana/panel-off.
. /usr/libexec/banana/one-panel
one_panel_dark top

# A quit from the menu ends this script along with zitch, so the panel is
# lit as soon as the signal comes.
trap one_panel_restore TERM INT HUP

# shellcheck disable=SC2086
./zitch --fullscreen --low-spec --butler "$APP_DIR/butler" $ARGS &
pid=$!
wait $pid
status=$?
while kill -0 $pid 2>/dev/null; do
	wait $pid
	status=$?
done
one_panel_restore
exit $status
