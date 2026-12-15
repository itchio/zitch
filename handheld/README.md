# Handhelds

zitch runs on arm64 Linux handhelds that have no X11 or Wayland. It is built
with the SDL2 host (`--no-default-features --features sdl-host`,
`src/host_sdl.rs`), dynamically linked against the firmware's `libSDL2`, with
everything else static. One binary built against a glibc 2.38 / SDL2 2.28
baseline runs across every tested firmware.

| Firmware | Tested devices | glibc / SDL2 / Display | Package / install | Deploy & shot targets |
| --- | --- | --- | --- | --- |
| [muOS](#muos) (Jacaranda, Andromeda, Supernova pre-release) | RG35XX H, RG40XX H, RG34XX SP | 2.38 / 2.28 (`mali`) | `.muxapp` (or PortMaster) | `handheld-deploy`, `handheld-shot` |
| [spruceOS](#spruceos) | TrimUI Brick Pro | 2.38 / 2.30 (`mali`) | `zitch-spruce.zip` (`App/`) | `spruce-deploy`, `spruce-shot` |
| [BananaOS](#bananaos) | RG DS Plus | 2.41 / 2.32 (`KMSDRM`, dual-screen) | `zitch-bananaos.zip` (Store app) | `bananaos-app`, `bananaos-deploy`, `bananaos-shot` |
| [Knulli](#knulli) | RG35XX H | 2.40 / 2.32 (`mali`) | `zitch-knulli.zip` (`roms/ports`) | `knulli-app`, `knulli-deploy`, `knulli-shot` |
| [PortMaster](#portmaster) | muOS, Knulli | Host firmware's libc / SDL2 | `zitch.zip` | `handheld-port`, `handheld-port-install` |

---

## Toolchain, building, and staging

### Prerequisites

- `aarch64-linux-gnu-gcc` and a rustup toolchain with the
  `aarch64-unknown-linux-gnu` target.
- `rsvg-convert` and `magick` (ImageMagick) for generating firmware icons and
  box art.
- `glslangValidator` (`glslang-tools`) for `make shim-check`.
- SSH access to a device. Pass `HANDHELD=root@<ip>` (or an SSH host alias) to
  the device targets.

### Sysroot

```
make handheld-sysroot HANDHELD=root@<muos-ip>
```

`handheld-sysroot` pulls `libc.so.6`, `libm.so.6`, `ld-linux-aarch64.so.1`,
`libgcc_s.so.1`, and `libSDL2` into `target/handheld-sysroot/lib`. We link
against those because the host cross-compiler package's glibc is newer than
2.38, and a binary bound to newer symbol versions will not load on glibc 2.38
firmwares.

The sysroot is pulled from a muOS device because it carries the
oldest glibc (2.38) and SDL2 (2.28) among the tested devices; spruceOS
(2.38 / 2.30), Knulli (2.40 / 2.32) and BananaOS (2.41 / 2.32) ship equal or
newer versions with the same soname, so the resulting binary runs on all of
them. Re-run `make handheld-sysroot` after `cargo clean` or a firmware update.

### Shared build targets

```
make handheld           # cross-compile release zitch + libzitch-sdl.so
make handheld-gl4es     # cross-compile gl4es (libGL.so.1, libOpenGL.so.0)
make handheld-love      # fetch the bundled LÖVE 11.5 runtime into target/handheld-love
make handheld-stage     # assemble the shared payload into target/handheld-stage
make shim-check         # run the SDL shim's GLSL rewrite tests on the host
make handheld-sdl-procs # refresh handheld/sdl-dynapi-procs.h from SDL2's source
make run-sdl            # run the SDL host on the desktop before a device round trip
```

`make handheld-stage` gathers the files shared by every package and most
deploys: the `zitch` binary, `libzitch-sdl.so`, `butler` (`7z.so`,
`libc7zip.so`), LÖVE 11.5 (`love` + `libs/`), `gl4es/`, and bundled licenses.
LÖVE links `libtheoradec.so.1`, which muOS Supernova dropped for libtheora
1.2's `libtheoradec.so.2`, so the stage builds the decoder from libtheora
1.1.1's source (pinned by SHA-256, BSD-3-Clause) into `libs/`.
It downloads `butler` from broth's `linux-arm64-head` channel
(`https://broth.itch.zone/butler`; the versioned `linux-arm64` channel lags
master), or uses a cross-built `butler` already placed in
`target/handheld-butler/`.

### CI and releases

The `muos` job ("handheld packages") in `.github/workflows/build.yml` runs on
an `ubuntu-22.04-arm` runner without a device sysroot and builds all three
release archives: `handheld-muxapp`, `handheld-port`, and `spruce-app`. It
checks the compiled binary with `objdump` and fails if it requires any symbol
version newer than `GLIBC_2.38`. The firmware's `libSDL2` is still loaded at
run time.

---

## Architecture (`src/handheld/`)

What every arm64 Linux handheld shares lives in `src/handheld/` (`content.rs`,
`running.rs`, `love.rs`, `appimage.rs`, `display.rs`); what differs between
firmwares sits behind the `Firmware` trait in `src/handheld/mod.rs`, one module
per firmware:

- `muos.rs` — detected by `/opt/muos/script/mux/launch.sh`.
- `spruce.rs` — detected by `CFW=SPRUCE` in the environment and
  `/mnt/SDCARD/spruce/scripts/appEnv.sh` (sourced by `launch.sh`; running over
  SSH directly needs it sourced first).
- `bananaos.rs` — detected by `NAME=BananaOS` in `/etc/os-release` and
  `/usr/libexec/banana/run-port`.
- `knulli.rs` — detected by `OS_NAME="knulli"` in `/etc/os-release` and
  `/usr/bin/emulatorlauncher`.

`handheld::firmware()` runs those checks in order at startup. Adding support
for another firmware means adding a module with a `detect()` function and an
`impl Firmware`.

The trait hooks cover:

- `systems` / `launch_rom`: discovering emulated systems and launching ROMs and
  fantasy console carts through the firmware's own launcher.
- `love_candidates`: fallback LÖVE binaries shipped by the firmware.
- `keeps_library_dir` / `game_env`: filtering inherited `LD_LIBRARY_PATH`
  entries and adjusting environment variables for launched games.
- `game_started` / `game_ended`: per-firmware hooks when a game takes and
  returns the screen (e.g. muOS's foreground process file, BananaOS's second
  panel backlight).
- `quit_combo`: ending a LÖVE or Linux game on a held hotkey + Start, where
  the firmware's own way out of a game ends zitch too.
- `hands_over_display`: releasing DRM master and restoring CRTCs around a
  launch on KMSDRM firmwares (`display.rs`).
- `second_screen` / `screens_lit`: dual-screen support and idle backlight
  blanking.
- `update_archive_dir`: where in-app self-update writes a downloaded release
  package, if the firmware supports one.

---

## Running games

Handhelds run ROMs and fantasy console carts through the firmware's emulators,
LÖVE games through the bundled LÖVE runtime, and native arm64 Linux builds
through the SDL shim.

The "Playable here" filter uses itch.io's upload scans to find games for
the device. You can still install unscanned games. Zitch also checks file
names and accepts archives with no platform tags.

Play calls `Launch.Inspect` with `deepProbe` enabled. Zitch offers compatible
manifest actions first, then falls back to scanned candidates if needed.
It skips helpers and checks each payload against the firmware's capabilities.
Among compatible fallback Linux launchers, Zitch keeps those closest to the
install root. If exactly one of those is a script, it wins. Unpacked AppImages
count at the depth of the original image. Compatible ROMs, cartridges and
LÖVE games remain available alongside the Linux choices.

A sandbox request in the cave settings or a manifest action blocks that
launch because the handheld cannot provide isolation.

Zitch passes the selected relative path and flavor to `Launch.External`,
including the original name and path for a manifest action. Butler locks
the installation, checks the license, validates the selection and sends
`ExternalLaunch` with the arguments and environment. Zitch hands over the
display and starts the process in its own group. It replies with
`started: true` after spawn, then answers `ExternalLaunch.Wait` once the
game and its launcher have finished. A failed spawn returns `started: false`.
Butler records playtime for acknowledged starts and releases the lock.
If Butler disconnects after spawn, Zitch keeps the game running and still
handles Quit, records local diagnostics and restores the screen on exit.
The install lock ends with the connection and Butler may lose playtime
for the interrupted session.

Zitch checks the architecture, interpreter, glibc requirements and display
libraries of Linux builds. When no choice works, the picker explains why.
Games must bring their own dependencies or use the firmware's libraries.
The handheld launch path skips desktop prerequisite installers.

Emulators use the firmware's configuration directories. LÖVE saves under
the game's `HOME`, which is `/data/home` on BananaOS and the root user's
home on the other firmwares. When you quit a ROM, zitch signals the emulator
and lets the firmware scripts finish their cleanup. After three seconds it
sends `SIGKILL` to processes that ignored `SIGTERM`, including muOS's
`muxretro`. When zitch itself quits during a game, it allows 1.5 seconds.

### ROMs and fantasy console carts

Supported formats (when the active firmware has an emulator for the system):

- Extension-matched ROMs: `.nes`, `.sfc`/`.smc`, `.gb`, `.gbc`, `.gba`,
  `.md`/`.gen`, `.32x`, `.sms`, `.gg`, `.pce`, `.lnx`, `.ngp`/`.ngc`, `.a26`,
  `.prg`/`.d64`/`.t64` (C64), `.tzx`/`.z80`/`.sna`/`.szx` (ZX Spectrum),
  `.adf` (Amiga), `.z64`/`.n64`/`.v64`.
- Disc images and header-identified systems: `.cue`, `.iso`, `.chd` (`psx`,
  `ps2`, `psp`, `saturn`, `segacd`, `dreamcast`), plus `nds` and `3ds` where
  the firmware provides an emulator. dash identifies disc systems from their
  headers once installed.
- Fantasy console carts: `.p8`/`.p8.png` PICO-8 carts (`pico8-cart`) and `.tic`
  TIC-80 carts (`tic80-cart`). butler reports these as cart payloads rather
  than ROMs, and zitch maps them onto the firmware's emulator path.

How systems are discovered and launched (RetroArch or standalone emulators) is
detailed under each firmware section below.

### LÖVE

Files: `.love`, or a folder with `main.lua` at its root.

Runs in LÖVE 11.5, shipped next to `zitch`. Because handheld firmwares either
lack LÖVE or bundle it inside individual apps that move between releases, itch
hosts an arm64 build as the `love-muos-11.5-arm64` redist (`make handheld-love`
fetches it; `handheld-stage` and all deploy/package targets include it).
Without the bundled copy, zitch falls back to any LÖVE binary the firmware
carries (`Firmware::love_candidates`). Games built for LÖVE 0.x are turned away
since 11.x cannot load them.

`launch_love` applies `handheld::game_env` (so LÖVE runs under the SDL shim and
without problematic frontend preloads) and sets `LOVE_GRAPHICS_USE_OPENGLES=1`
so it requests an ES context outright instead of probing desktop core and 2.1
first. Games handle the pad themselves (there is no keyboard mapping helper)
and quit via their own quit option or the firmware's kill combo.

### Linux builds and AppImages

Zitch starts arm64 Linux builds and scripts in Butler's prepared working
directory with the selected action's arguments. It captures stderr and the
exit status directly. The game inherits the app's home directory. When
zitch creates `.itch/temp` for the run, it sets `TMP` and `TEMP` to that
directory and removes it on exit.
`handheld::game_env` adds the following settings.

- `SDL_DYNAMIC_API` pointing at `libzitch-sdl.so`, built from
  `handheld/sdl-dynapi.c` by `make handheld` and deployed next to `zitch`.
- `gl4es/` prepended to `LD_LIBRARY_PATH` (after firmware-specific filtering),
  providing `libGL.so.1` and `libOpenGL.so.0` for builds that link desktop GL.
- `LANG=en_US.UTF-8` when unset, since firmwares often leave locale unset and
  games read it without checking.
- Any firmware-specific adjustments from `Firmware::game_env`.

An AppImage (e.g. Cro-Mag Rally, https://jorio.itch.io/cromagrally) mounts
itself with FUSE 2, which handheld firmwares lack. Before launch choices are
built, Play unpacks each AppImage next to itself using its own
`--appimage-extract` into `<name>.AppImage.d` (`handheld::unpack`, cached by
modification time). Zitch repeats inspection only after extracting new
content. It offers the tree's `AppRun` under the image's name and checks
the Linux executables inside the tree for compatibility.

Only an SDL2 built with the dynamic API enabled (the default) can be routed. A
game with it disabled, or using SDL3 or another windowing library, cannot open
a display. Quit with the game's own quit option.

### The SDL shim (`handheld/sdl-dynapi.c`)

Games typically carry their own SDL2 built for X11, Wayland, or KMSDRM, which
cannot open the screen on `mali` devices (or need runtime GL/cursor/init fixes
across firmwares). SDL2's dynamic API lets that copy delegate every call to
another library instead; the shim routes it into the firmware's `libSDL2`,
loaded from `/usr/lib` or `/usr/lib/aarch64-linux-gnu` (`ZITCH_SDL_LIB`
overrides the path).

Each workaround in the shim was added for a particular game. Name the game,
with its itch.io URL, when adding another.

- **McPixel 3** (https://devolverdigital.itch.io/mcpixel-3): the routing
  itself. SDL 2.24 built into an unstripped static executable. A firmware
  library's jump table may not match upstream's order, so entries are matched
  by name: the shim reads each SDL stub in the game to find its slot, checks it
  against `handheld/sdl-dynapi-procs.h` (`make handheld-sdl-procs` refreshes it
  from SDL's source), and fills the rest from that list. It refuses a game
  whose stubs disagree. SDL2 built into one of the game's own shared libraries
  is routed the same way. **Cro-Mag Rally**
  (https://jorio.itch.io/cromagrally) ships an SDL2 built without optimization,
  whose stubs add the table's page offset in a separate instruction; the reader
  follows that too.
- **Anodyne** (https://han-tani.itch.io/anodyne): two-target shaders. The shim
  answers lookups of `glShaderSource`, `glLinkProgram`, and `glDeleteShader`
  with wrappers. FNA hands the driver GLSL ES 1.00 shaders, which have one
  color target; one that writes to `gl_FragData[1]` or higher is rewritten as
  GLSL ES 3.00 on an ES 3 context, along with the shaders it is linked with,
  since a program holds one version. A shader that enables
  `GL_EXT_draw_buffers` itself (such as LÖVE's multi-canvas shaders) compiles
  as is and is left alone.
- **Undrium** (https://bitglint.itch.io/undrium): MonoGame. A .NET game has no
  SDL2 of its own and loads the firmware's, which asks the shim too. That one
  keeps its own entries with only `SDL_GL_GetProcAddress` swapped, so the GL
  wrappers apply to it (and to LÖVE). MonoGame's DesktopGL build reads the
  first digits of the version string, mistakes `"OpenGL ES 3.2 ..."` for GL 1.1
  and refuses to start without framebuffer objects, so next to a
  `MonoGame.Framework.dll` the shim reports `"3.2 OpenGL ES 3.2 ..."` instead,
  and fills in `glPolygonMode`, `glDepthRange`, `glClearDepth`, `glDrawBuffer`,
  `glGetTexImage`, and `glMapBuffer`, which ES lacks. Its shaders are already
  the GLSL ES ones it ships for phones.
- **Celeste 64** (https://maddymakesgamesinc.itch.io/celeste64): desktop core
  profile and GLSL 330. Foster keeps SDL2 inside `libFosterPlatform.so` and
  asks for a 3.3 core, forward-compatible context, which EGL refuses. The shim
  wraps `SDL_GL_SetAttribute`: a core profile becomes ES, versions past 3.2 are
  clamped, and the forward-compatible flag is dropped. The desktop flag follows
  the latest profile asked for — LÖVE asks for 3.2 core, rejects the ES context
  it gets, then asks for 2.1 and ES in turn, and would emit GLSL 120 if the
  version string still read as desktop GL (a compatibility profile is left to
  fail). From then on the game counts as desktop GL (the wrappers above apply,
  and `glDrawBuffers` of `GL_BACK_LEFT` becomes `GL_BACK`). Shaders declaring
  `#version 130` through `460` are rewritten as `300 es`: version line, default
  precisions, and integer literals promoted to float where desktop GLSL
  converts them and ES does not (arguments to the shader's own float
  parameters, operands beside a float literal, float initializers).
  Constructors already convert, overloads whose parameter types differ are left
  alone, and so are built-in calls like `clamp(x, 0, 1)` until a game needs
  them. `make shim-check` runs the rewrite on the host over
  `handheld/glsl-tests` and validates the output with `glslangValidator`; add
  a test case there for each new pattern.
- **Labyrinth of Legendary Loot**
  (https://dominaxis-games.itch.io/labyrinth-of-legendary-loot): custom cursor.
  Handheld video drivers without cursor support return `NULL` from
  `SDL_CreateColorCursor`, which LÖVE turns into a fatal `"Cannot create
  cursor"` at the title screen. The shim returns a stand-in cursor from the
  three `SDL_Create*Cursor` entries when SDL has none; `SDL_SetCursor` and
  `SDL_FreeCursor` skip cursors that are not theirs.
- **Cro-Mag Rally** (https://jorio.itch.io/cromagrally): desktop OpenGL. The
  game links `libGL.so.1` and `libOpenGL.so.0`, which the firmwares lack. zitch
  ships its own build of gl4es (`make handheld-gl4es`, in `gl4es/` next to the
  binary) under both names on `LD_LIBRARY_PATH`; games using GLES directly
  never load it. Because a constructor-initialized gl4es can crash before a
  context exists (as muOS's `/usr/lib/gl4es` does), zitch builds gl4es with
  `-DNO_INIT_CONSTRUCTOR=ON` and the shim starts it from its
  `SDL_GL_CreateContext` wrapper: handing it the firmware's
  `SDL_GL_GetProcAddress` and drawable size, then calling `initialize_gl4es`.
  `LIBGL_ES=2` is set unless the game sets it.
- **Air Delivery** (https://pianoman373.itch.io/air-delivery): a PICO-8 export
  for the Raspberry Pi whose `SDL_Init` asks for every subsystem. spruceOS's
  `libSDL2` is built without sensors, so init fails with `"SDL not built with
  sensor support"` and the game exits before drawing. The shim wraps `SDL_Init`
  and `SDL_InitSubSystem`: a failed init is retried without the sensor and
  haptic subsystems.

Debugging tips:

- `ZITCH_SDL_TRACE=1` in the game's environment logs every GL lookup and prints
  a backtrace on a crash. A desktop GL function that ES lacks shows up as a
  lookup returning `(nil)` followed by a segfault in JIT code.
- `SIGTERM` crashes a .NET game in the Mali driver during runtime teardown, so
  quit through the game's own menu when checking its exit code.

---

## Development and testing

### Launch flags and screenshots

Every firmware's launch script reads extra flags from an `args` file next to
the binary (one line, no quotes). Each firmware's `*-shot` target uses the
shared `SHOT_RUN` helper in `Makefile` to write `--screenshot /tmp/zitch.png
$(ARGS)` into `args`, trigger a normal menu launch over SSH, wait for `zitch`
to exit, remove `args`, print `zitch.log`, and fetch the PNG:

```
make handheld-shot HANDHELD=root@<ip> ARGS="--screenshot-script wait:10000,capture"
make spruce-shot   HANDHELD=<host>    ARGS="--screenshot-script wait:10000,capture"
make bananaos-shot HANDHELD=root@<ip> ARGS="--screenshot-script wait:10000,capture"
make knulli-shot   HANDHELD=root@<ip> ARGS="--screenshot-script wait:10000,capture"
```

`--screenshot` reads back from GL. To capture what is actually on the panel,
see the raw capture note under each firmware below.

### Sign in

Scan the QR code on first run, or pass
`ARGS="--api-key-file <path on device>"` (a file containing just the key).
butler saves the profile in its database after that; delete the key file from
the device once signed in.

### Testing self-update off-device

```
ZITCH_SELF_UPDATE_DIR=/tmp/archive ZITCH_SELF_UPDATE_VERSION=0.0.1 make run
```

---

## Firmwares and packaging

### muOS

Tested on the Anbernic RG35XX H (Jacaranda), RG34XX SP (Andromeda 2606.0) and
RG40XX H (Andromeda, and the Supernova pre-release `2612_SUPERNOVA`).

#### Commands and packaging

```
make handheld-deploy HANDHELD=root@<ip>   # copy binary, shim, mux_launch.sh, LÖVE, gl4es, and theme glyphs
make handheld-shot   HANDHELD=root@<ip>   # deploy, launch via muxfrontend, fetch /tmp/zitch-handheld.png
make handheld-muxapp                      # package target/zitch.muxapp for Archive Manager
make handheld-glyph                       # render handheld/glyph.svg as Jacaranda PNG + Andromeda SVG
```

- `handheld-deploy` does **not** copy `butler`: copy `butler`, `7z.so`, and
  `libc7zip.so` (from `target/handheld-butler/` or a `.muxapp`) into
  `/mnt/mmc/MUOS/application/zitch/`. Use a Butler build with `Launch.Inspect`
  and `Launch.External`. Refresh the cached binary when switching protocols.
  `handheld-muxapp` bundles them via
  `handheld-stage`.
- **`.muxapp` archive:** A plain zip whose top level is the `zitch/` app
  folder, unpacked with `unzip -o` into the Applications directory by muOS's
  Archive Manager (`script/mux/extract.sh` in `MustardOS/internal`). Paths must
  be relative with no `..`, entries must be regular files or directories, and
  executable bits come from the zip. Copy `target/zitch.muxapp` to
  `/mnt/mmc/ARCHIVE` and install via Applications > Archive Manager.
- **Updating:** "Check for zitch update" in the menu drawer downloads the
  latest GitHub release's `.muxapp` into `/mnt/mmc/ARCHIVE`. Quit zitch and
  install it from Archive Manager.

#### Menu integration and storage

- App directory: `/mnt/mmc/MUOS/application/zitch/`, launched by
  `handheld/mux_launch.sh`.
- `SETUP_APP` (in `/opt/muos/script/var/func.sh`) sets `HOME` and
  `XDG_CONFIG_HOME` to `/root`; `mux_launch.sh` overrides them afterward so
  config and butler's database live in `home/.config/zitch`, covers in
  `home/.cache/zitch`, and logs in `zitch.log` next to the binary.
- List icons (`ICON: zitch`): Jacaranda themes use a 26×26 grayscale+alpha PNG
  (color type 4) and Andromeda themes use an 80×80 black-filled SVG.
  `handheld-deploy` copies both into
  `/mnt/mmc/MUOS/theme/MustardOS/glyph/muxapp/`.
- `handheld-shot` launches the app the same way picking it from the menu does:
  write `/tmp/app_go` and `/tmp/act_go` (`/run/muos/application` and
  `/run/muos/action` on Andromeda), kill `muxfrontend` with `SIGKILL` (it
  ignores `SIGTERM`), and touch `/tmp/safe_quit` (`/run/muos/safe_quit` on
  Andromeda). `frontend.sh` runs `mux_launch.sh` and restarts the frontend when
  zitch exits.
- Do not run `zitch` directly over SSH while `muxfrontend` is still up: both
  draw into the same framebuffer and the frontend's background bleeds through.

#### Emulators and runtime quirks

- ROMs and carts launch the way the muOS menu launches them: write
  `/tmp/rom_go`, `/tmp/gov_go`, and `/tmp/flt_go` (`/run/muos/content`,
  `governor`, and `filter` on Andromeda), run `/opt/muos/script/mux/launch.sh`,
  and wait for it to return. The script always exits 1 (its last line is a
  Discord check), so its exit status is ignored. Quit RetroArch with Menu held
  + Start.
- System and default core discovery: on Jacaranda from
  `/opt/muos/share/info/assign/<system>/global.ini`; on Andromeda from
  `core.json` in `/opt/muos/share/info/manifest` (with a user override in
  `/run/muos/storage/info/manifest`), matching ids against each system's
  `friendly` list and filtering out cores restricted to other boards. The
  Andromeda pre-release's `libretro.json` and `external.json` are not read.
  The Supernova pre-release has a file per system instead,
  `manifest/core/<namespace>/<system>.json` in the same two places, with the
  same fields; a user file replaces the firmware's system of the same name.
  PICO-8 and TIC-80 carts use the default core of `PICO-8` and `TIC-80`.
- The muOS panic combo (`R2 + Select + B`) kills the process named in
  `/opt/muos/config/system/foreground_process`. zitch writes the game's pid
  there while a game runs and restores its own binary name (`zitch` or
  `zitch.aarch64`) afterward.
- muOS starts apps with `LD_PRELOAD=libmucursor.so` (whose `SDL_Init` override
  returns `-1` for any SDL2 inside a bundled shared library) and with
  `/usr/lib/gl4es` (which crashes at first call) and `/opt/muos/frontend` on
  `LD_LIBRARY_PATH`. `muos.rs` clears `LD_PRELOAD` and strips those directories
  for launched games.

#### Device notes (RG35XX H / RG40XX H)

- muOS 2601, kernel 4.9, glibc 2.38, 4× Cortex-A53, 1 GB RAM.
- No `/dev/dri`. `/dev/fb0` is 640×480 32bpp. SDL2 2.28 with a custom `mali`
  video driver on top of the Mali blob; GLES 3.2 on Mali-G31.
- One evdev controller, `muOS-Keys`. `SETUP_SDL_ENVIRONMENT` exports the
  gamecontrollerdb mapping; triggers come through as axes.
- Raw framebuffer dump:

```
ssh root@<ip> 'head -c 1228800 /dev/fb0' > fb.raw
python3 -c "from PIL import Image; Image.frombytes('RGBA',(640,480),open('fb.raw','rb').read(),'raw','BGRA').save('fb.png')"
```

---

### spruceOS

Tested on the TrimUI Brick Pro. spruce overlays glibc 2.38 and its own SDL2
2.30 (TrimUI's build, `mali` video driver, dynamic API on) onto the stock
TinaLinux rootfs, so the shared arm64 binary runs as is.

#### Commands and packaging

```
make spruce-deploy HANDHELD=<host>   # copy stage + launch.sh + config.json + icon into App/zitch
make spruce-shot   HANDHELD=<host>   # deploy, launch from the menu, fetch /tmp/zitch-spruce.png
make spruce-app                      # package target/zitch-spruce.zip, to unzip into App/
make spruce-icon                     # render the 70x70 gold app icon
```

- `HANDHELD` is an SSH host; spruce's dropbear logs in as `root` (or via a
  configured host alias).
- **Updating:** No in-app self-update. Unzip a newer `zitch-spruce.zip` over
  `/mnt/SDCARD/App/zitch/`; config, database, covers, and installed games live
  in `Saves/zitch` and are left alone.

#### Menu integration and storage

- A spruce app is a folder under `/mnt/SDCARD/App/` with `config.json` (label,
  icon, launch script, description, supported device names) and `launch.sh`
  (both in `handheld/spruce/`).
- Picking it in the menu (PyUI / `MainUI`) writes `/tmp/cmd_to_run.sh` holding
  `cd <folder>; ./launch.sh` and exits; spruce's `principal.sh` runs the file
  with its output discarded and restarts the menu when it returns.
  `spruce-shot` drives this same handoff.
- `launch.sh` sources `/mnt/SDCARD/spruce/scripts/appEnv.sh` (`CFW=SPRUCE`,
  `SPRUCE_PLATFORM`, `SSL_CERT_FILE`), exports `SPRUCE_DEVICE_NAMES`, logs to
  `zitch.log` in the app folder, and points `HOME` / `XDG_*` at
  `/mnt/SDCARD/Saves/zitch`.
- Icon: 70×70 PNG (`itch.png`) drawn in the SPRUCE theme's gold (`#d7b45f`); a
  theme can override it under `icons/app/`.
- Pad mapping: TrimUI's `trimui_inputd` presents an Xbox 360 controller laid
  out by position, so on Nintendo-labelled boards SDL's A would be the button
  labelled B. `launch.sh` exports a label-named `SDL_GAMECONTROLLERCONFIG` for
  TrimUI boards (`Brick`, `BrickPro`, `SmartPro`, `SmartProS`), and calls
  `export_sdl_gamecontroller_map` on other boards.

#### Emulators and runtime quirks

- Emulators are folders under `/mnt/SDCARD/Emu/` (`GB`, `SFC`, `PS`, ...), each
  with a `config.json` naming its launcher and cores. `spruce.rs` maps dash IDs
  to those folders and reads each existing folder's label and active core.
- Core selection matches `standard_launch.sh`: `Emulator_<PLATFORM>`, then the
  `Emulator*` option whose device list matches `SPRUCE_DEVICE_NAMES`, then
  `Emulator_64`, then `Emulator`, then `default_emulator`.
- Every folder names `../../spruce/scripts/emu/standard_launch.sh`, which
  determines the system from the `Emu/<NAME>/` segment in its own path. zitch
  runs it via that relative path (`Emu/<NAME>/../../spruce/scripts/emu/standard_launch.sh "<rom>"`),
  with `HOME=/mnt/SDCARD` and without zitch's `SDL_GAMECONTROLLERCONFIG`. The
  ROM stays in zitch's install folder; the script selects the user's core, sets
  the governor, runs RetroArch or the standalone emulator with spruce's config
  and pad map, and returns on exit.
- PICO-8 carts route to `Emu/PICO8` when `pico8_64` and `pico8.dat` are present
  in `/mnt/SDCARD/BIOS/`, otherwise to `Emu/FAKE08`.

#### Device notes (TrimUI Brick Pro)

- Kernel 4.9, PowerVR GE8300 with GLES via `/usr/lib/libEGL.so` and `/dev/dri`
  present, 1024×768 32bpp `/dev/fb0` (stride 4096).
- Virtual pad `TRIMUI Player1` on `js0` from `trimui_inputd`.
- PortMaster is preinstalled under `/mnt/SDCARD/Persistent/portmaster` with
  ports in `/mnt/SDCARD/Roms/ports`.
- Raw panel capture: `/usr/trimui/bin/fbscreencap`.

---

### BananaOS

Tested on the Anbernic RG DS Plus.
[BananaOS](https://github.com/JorreFog/BananaLinux) is a Buildroot system with
glibc 2.41 and SDL2 2.32 (KMSDRM, no X11 or Wayland), both newer than the
sysroot baseline, so the shared arm64 binary runs as is. Its root filesystem is
a read-only squashfs; everything writable lives under `/data` (exFAT — no Unix
permissions, though binaries execute from it).

#### Commands and packaging

```
make bananaos-app                         # package target/zitch-bananaos.zip
make bananaos-deploy HANDHELD=root@<ip>   # install the zip through the device's Store
make bananaos-shot   HANDHELD=root@<ip>   # deploy, launch from banana-ui, fetch /tmp/zitch-bananaos.png
```

- SSH is dropbear without an `sftp-server`, so the targets use `scp -O`.
- `target/zitch-bananaos.zip` holds one `zitch/` folder: the stage,
  `libmodplug.so.1`, `launch.sh`, the tile image, and `app.json`, which tells
  the Store how the folder is laid out and to keep `zitch.log` and `args`
  across updates. CI attaches it to releases as
  `zitch-<version>-bananaos.zip`. The Store writes the folder's `VERSION`
  from the release tag.
- `bananaos-deploy` uploads the zip and runs the Store's package manager
  (`/usr/share/banana/apps/store/rocknixds-store install`) on a one-app
  catalog that names it, so a deploy lands as a Store install does. The Store
  swaps the folder into place, so deploying while zitch is running succeeds
  (the running instance keeps using the old build until restarted).
- The menu rescans its shelves only on its home screen. After the first
  install, go back to the home row (or restart `banana-ui`) before
  `bananaos-shot`.
- BananaOS has no LÖVE, so the bundled one is used, and it requires
  `libmodplug.so.1`, which BananaOS lacks. `bananaos-app` fetches Debian's
  arm64 `libmodplug1` package (pinned by SHA-256, public domain) and puts
  `libmodplug.so.1` in `zitch/libs/`.
- The Store updates an installed app from its GitHub releases once the app
  is in BananaOS's catalog (`store/catalog.json` in BananaLinux); zitch is not
  listed there yet. `/data/home/zitch` is untouched by redeploys.

#### Menu integration and storage

- zitch is a BananaOS Store app: the Store unpacks the folder into
  `/data/store/apps/zitch` and writes a tile, `/data/store/tiles/itch.io.sh`,
  which appears on the menu's Apps shelf and is run by
  `/usr/libexec/banana/run-store-app`. That hands it the top panel
  (`SDL_KMSDRM_FIRST`) and sets `HOME=/data/home`, with both panels lit.
- `handheld/bananaos/launch.sh` is what the tile runs. It turns the bottom
  panel's backlight off before zitch starts and back on after, as
  `run-port` does for a port. The tile image is `itch.io.png` (512×512, white
  glyph on itch.io red).
- `launch.sh` keeps config, butler's database, and cover cache under
  `/data/home/zitch`, installs games to `/data/home/zitch/games`
  (`ZITCH_INSTALL_DIR`, visible in the Files app), logs to `zitch.log` in the
  app folder, and exports the RG DS pad map from `SDL_GameControllerDB` without
  the nonexistent right stick. The device tree maps the A label to `BTN_EAST`,
  so the map already names buttons by their labels.
- A home-row tile that launches on one press needs an `[app]` entry in
  BananaOS's read-only `rnds/systems.cfg`, so zitch stays on the Apps shelf
  until BananaOS adds one.
- Writing a script path to `/run/banana/launch` tells `banana-ui` to launch it
  as if picked in the menu (used by `bananaos-shot`). The menu's own log is
  `/data/banana/logs/banana-ui.log`.

#### Dual-screen, KMSDRM, and emulators

- **Dual screens and touch:** The two panels are separate SDL displays. zitch
  draws its interface on the bottom panel (`DSI-1`, which has the touchscreen;
  SDL finger events map to egui touches with the first finger as the pointer)
  and shows the logo on the top panel (`DSI-2`, `Second` in `host_sdl.rs`,
  redrawn only when its content changes). At start, zitch lights the bottom
  panel by removing `/run/banana/panel-off` and writing `0` to `bl_power`
  (`bananad` keeps whichever panel that file names dark across wake). While a
  LÖVE or Linux game runs, it draws on the top panel and zitch darkens the
  bottom one.
- **Idle blanking:** `banana-ui`'s idle dimming pauses while an app runs, so
  `BananaOs::screens_lit` turns both `/sys/class/backlight/*/bl_power` nodes
  off after idle and relights them on wake, start, and exit.
- **DRM master handover (`display.rs`):** Under KMSDRM only the DRM master can
  flip frames onto a panel, and zitch's window stays open behind a launched
  game. Because
  `Firmware::hands_over_display` is true on BananaOS, `handheld::hand_over()`
  saves active CRTCs (framebuffer, mode, connectors via the `drm` crate) and
  drops DRM master once the user picks what to run, then reclaims master and
  restores any CRTC that changed once the game exits (LÖVE puts back the
  framebuffer it found, whereas RetroArch leaves CRTCs empty, which would cause
  `EBUSY` on subsequent flips). It allows up to five seconds for the driver
  to release the display.
- **ROMs and emulators:** Systems come from `/run/banana/systems.conf` (the
  image's list with the card's merged over it; falls back to
  `/etc/banana/systems.conf`). Each section's `run` line is the launcher (e.g.
  `/usr/libexec/banana/run-retroarch gpsp %ROM%`). zitch launches ROMs the way
  `banana-ui` does: expanding `%ROM%` and `%SYSTEM%`, setting `BANANA_ROM` and
  `BANANA_SYSTEM`, switching the governor via `/usr/bin/banana-perf` to the
  section's `perf` value (restoring zitch's own `[storeapps]` one afterward),
  and stripping the launcher's and zitch's environment variables (`XDG_*`, pad map,
  `SDL_KMSDRM_*`, `PYSDL2_DLL_PATH`, resetting `HOME=/`). The launchers read
  the user's own core/emulator choices (BananaFront, RetroArch, DS emulators).
  The bottom panel stays lit while a ROM runs since DS games use both screens.
  The menu's DRM lease and Pokémon companion sockets are not passed on, so DS
  emulators run without the companion overlay.

#### Device notes (RG DS Plus)

- RK3566, Mesa Panfrost GLES, Buildroot, glibc 2.41, SDL2 2.32 (KMSDRM).
- Two 1024×768 panels: top is `DSI-2`, bottom is `DSI-1` with touchscreen.
- Single-stick pad (`retrogame_joypad`).

---

### Knulli

Tested on the Anbernic RG35XX H with Knulli Scarab (20260511).
[Knulli](https://knulli.org) is a Batocera fork: a Buildroot system with glibc
2.40 and SDL2 2.32 (`mali` video driver, no X11, Wayland or DRM), both newer
than the sysroot baseline, so the shared arm64 binary runs as is. Its root
filesystem is a read-only squashfs under a tmpfs overlay; everything that
persists lives under `/userdata` (exFAT — no Unix permissions or symlinks,
though binaries execute from it).

#### Commands and packaging

```
make knulli-deploy HANDHELD=root@<ip>   # copy stage into roms/ports/zitch and itch.io.sh beside it
make knulli-shot   HANDHELD=root@<ip>   # deploy, launch from the menu, fetch /tmp/zitch-knulli.png
make knulli-app                         # package target/zitch-knulli.zip, to unzip into roms/ports
```

- **Installing:** Unzip `zitch-knulli.zip` into `/userdata/roms/ports` (the
  `roms/ports` folder of the card or network share) and have EmulationStation
  update its game lists; "itch.io" appears under Ports.
- **Updating:** No in-app self-update. Unzip a newer `zitch-knulli.zip` over
  the old one; config, database, and covers live under `/userdata/system`
  and installed games under `/userdata/itch-games`, and are left alone.

#### Menu integration and storage

- EmulationStation lists every `.sh` in `/userdata/roms/ports` and runs it
  through `emulatorlauncher`. `handheld/knulli/itch.io.sh` is that script; the
  app folder `zitch/` sits beside it and holds no `.sh` of its own, so the
  menu shows one entry.
- The entry's picture and description are in `handheld/knulli/gamelist.xml`.
  `itch.io.sh` sends it to EmulationStation's `/addgames/ports` on the first
  run, which merges it into the user's `gamelist.xml`, and then creates
  `.listed` in the app folder so later runs keep the user's edits. Delete
  `.listed` to send it again.
- `itch.io.sh` keeps config and butler's database under
  `/userdata/system/.config/zitch`, the cover cache under
  `/userdata/system/.cache`, and logs to `zitch.log` in the app folder.
- Games install to `/userdata/itch-games` (`ZITCH_INSTALL_DIR`), which the
  file manager and the network share show, and which stays when the app folder
  is deleted.
- `emulatorlauncher` sets `SDL_GAMECONTROLLERCONFIG` for a port, naming
  buttons by position, so on Nintendo-labelled boards SDL's A is the button
  labelled B. `itch.io.sh` swaps the A/B and X/Y pairs so the map names
  buttons by their labels.
- EmulationStation's web API on `localhost:1234` launches an entry as a menu
  pick does (`curl -X POST -d /userdata/roms/ports/itch.io.sh
  localhost:1234/launch`, used by `knulli-shot`); `/reloadgames` rescans the
  folders and `/runningGame` reports what is up. A launch sent while a reload
  is still going is accepted and dropped. The launcher's own output is in
  `/userdata/system/logs/es_launch_stdout.log` and `es_launch_stderr.log`.

#### Emulators and runtime quirks

- **ROMs and emulators:** zitch starts a ROM the way the menu does, with
  `emulatorlauncher -system <name> -rom <path>`, which picks the emulator and
  core, writes the emulator's config (bezels and shaders included), and runs
  it. The menu passes its pad options (`-p1index`, `-p1guid`, …) to the
  launcher only, so zitch copies them from the command line of the
  `emulatorlauncher` it was started by. The launcher's and zitch's environment
  (`XDG_*`, pad map) is stripped. The launcher's log lines go to `zitch.log`.
- **Systems:** A system runs here when it has an emulator in
  `/usr/share/knulli/configgen/configgen-defaults.yml` (the board's
  `configgen-defaults-arch.yml` wins) and, for a libretro core, the core file
  exists in `/usr/lib/libretro`. The user's `global.emulator`, `<system>.emulator`
  and `<system>.core` in `/userdata/system/knulli.conf` win over both, as they
  do in the launcher. Display names come from
  `/usr/share/emulationstation/es_systems.cfg`. PICO-8 carts go to the system
  `pico8` (Fake-08 unless the user installed the official one).
- **Quitting a game:** RetroArch quits on the firmware's hotkey + Start and
  comes back to zitch. LÖVE and Linux games have no firmware combo that leaves
  zitch up, so zitch reads the pad behind them and ends the game when hotkey +
  Start is held for half a second (`Firmware::quit_combo`, `host_sdl.rs`); the
  pad is read once a second there, so it takes up to a second and a half.
  The "Launching…" screen shows this combo.
  Knulli's kill combo (R1 + L2 twice) asks EmulationStation to end what it
  launched, which is zitch and everything under it, so it returns to the menu.
- **LÖVE:** Knulli ships no LÖVE; the bundled 11.5 finds its libraries on the
  firmware.
- `knulli-mouse: not found` in `es_launch_stderr.log` after a port exits is
  the firmware's own.

#### Device notes (RG35XX H)

- Allwinner H700, Mali-G31, `/dev/fb0` 640×480, kernel 4.9.
- One pad, `Anbernic RG35XX-H Controller` on `/dev/input/event1`; the d-pad is
  a hat. Writing `input_event` structs to that node works as a fake press.
- `knulli-screenshot <file>` captures what is on the panel.

---

### PortMaster

Cross-firmware port package built from the same `handheld-stage` payload.

#### Commands and packaging

```
make handheld-port                        # package target/zitch.zip
make handheld-port-install HANDHELD=root@<muos-ip>   # install via harbourmaster over SSH (muOS path)
```

- `target/zitch.zip` places `itch.io.sh` beside a `zitch/` folder containing
  the stage, with the binary renamed to `zitch.aarch64` per PortMaster
  convention. `handheld/portmaster/` holds `itch.io.sh` and the catalog files
  (`port.json`, `README.md`, `gameinfo.xml`, `screenshot.png`).
- **Installing:** `make handheld-port-install` runs `harbourmaster install`
  over SSH on muOS; dropping `zitch.zip` into the firmware's PortMaster
  `autoinstall` folder (e.g. `MUOS/PortMaster/autoinstall` on muOS) installs it
  the next time PortMaster opens. On muOS the folder lands in
  `/mnt/mmc/ports/zitch` and the script in `/mnt/mmc/ROMS/Ports` (listed under
  Explore > Ports).
- **Updating:** Launched with `--no-self-update`; PortMaster manages updates
  instead of zitch's in-app updater. Install a newer port zip through
  PortMaster using the same steps as initial installation.

#### Storage and behavior across firmwares

- Config, butler's database, cover cache, and installed games live under
  `home/` inside the port folder, so PortMaster's uninstall removes them too.
  Logs go to `log.txt` in the port folder. Extra flags are read from `args`
  like the other launch scripts.
- On **muOS**, `muos::detect()` succeeds so ROMs, fantasy console carts, LÖVE,
  and Linux builds all work, and likewise `knulli::detect()` on Knulli. On
  other firmwares where PortMaster runs (ROCKNIX, ArkOS, NextUI), zitch is a
  library and installer only; launching games requires a `Firmware` module for
  that firmware.
- On **Knulli**, PortMaster is installed from EmulationStation's Device
  Settings, under `/userdata/system/.local/share/PortMaster`. The port lands in
  `roms/ports`, with the same script and folder names as the Knulli package, so
  remove one before installing the other. `itch.io.sh` swaps the A/B and X/Y
  pairs there as the Knulli package does.
- To launch the PortMaster install over SSH on muOS the way Explore does:

```
printf "itch.io\nexternal\nExternal - Ports\n\n\nexternal\n/mnt/mmc/ROMS/Ports\n\nitch.io.sh\n" > /run/muos/content
kill -9 $(pidof muxfrontend); touch /run/muos/safe_quit
```

(On muOS Jacaranda: `/tmp/rom_go` and `/tmp/safe_quit`.)
