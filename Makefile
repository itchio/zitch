.PHONY: cover-icons handheld-host build release run run-verbose run-handheld run-tv shot shots shots-baseline shots-check check fmt clean help sync-butler handheld handheld-sysroot handheld-deploy handheld-shot handheld-love handheld-glyph handheld-gl4es handheld-stage handheld-muxapp handheld-port handheld-port-install handheld-sdl-procs spruce-icon spruce-deploy spruce-shot spruce-app bananaos-app bananaos-deploy bananaos-shot knulli-deploy knulli-shot knulli-app run-sdl shim-check

# Extra flags for the app, e.g. make run ARGS="--api-key-file ~/.itch-key"
ARGS ?=
# Config dir under ~/.config to use. kitch borrows that app's saved login
# for development; close kitch first. APP=zitch for a clean database.
APP ?= kitch
SHOT ?= /tmp/zitch.png
# A butler checkout, for regenerating src/butlerd/types.rs.
BUTLER_DIR ?= ../butler
# Input to play before the screenshot, e.g. SCRIPT="down,down,right,enter"
SCRIPT ?=

help:
	@echo "make build        compile a debug binary"
	@echo "make release      compile an optimized binary to target/release/zitch"
	@echo "make run          build and launch the app"
	@echo "make run-verbose  same, logging every JSON-RPC message"
	@echo "make run-handheld lay out for a 640x480 handheld screen, scaled to the window"
	@echo "make run-tv       fullscreen, minimized while a game runs"
	@echo "make shot         launch, write a screenshot to \$$SHOT ($(SHOT)), exit"
	@echo "                  SCRIPT=\"down,right,enter\" plays input first"
	@echo "make shots        the same at 640x480, 1280x720 and 1920x1080, to /tmp/zitch-*.png"
	@echo "make shots-baseline  capture every scene to target/shots/baseline"
	@echo "make shots-check     capture again and compare against the baseline"
	@echo "make check        formatting, lints and tests, as CI runs them"
	@echo "make clean        remove build output"
	@echo "make sync-butler  regenerate src/butlerd/types.rs from \$$BUTLER_DIR ($(BUTLER_DIR))"
	@echo "make cover-icons  rebuild assets/fonts/itch-covers.ttf from itch-covers.json, needs toiconfont"
	@echo "make handheld     cross-compile the SDL host for arm64 Linux handhelds (make handheld-sysroot once first; see handheld/README.md)"
	@echo "make handheld-gl4es   cross-compile gl4es, the libGL Linux builds get on the device"
	@echo "make handheld-deploy  copy it into the muOS Applications menu over ssh (HANDHELD=root@<ip>)"
	@echo "make handheld-shot    run it on the device headlessly and fetch a screenshot (HANDHELD=root@<ip>)"
	@echo "make handheld-love    fetch the LÖVE runtime the device builds ship, into target/handheld-love"
	@echo "make handheld-glyph   render handheld/glyph.svg as the muOS list icon, target/zitch-glyph.{png,svg}"
	@echo "make handheld-muxapp  package it with butler and LÖVE as target/zitch.muxapp for the muOS Archive Manager"
	@echo "make handheld-port    package the same as target/zitch.zip, a PortMaster port"
	@echo "make handheld-port-install  install the port on the device through harbourmaster over ssh"
	@echo "make handheld-sdl-procs  refresh handheld/sdl-dynapi-procs.h from SDL2's source"
	@echo "make spruce-deploy    copy it into the spruceOS App folder over ssh (HANDHELD=<host>)"
	@echo "make spruce-shot      run it on a spruceOS device from its menu and fetch a screenshot"
	@echo "make spruce-app       package it as target/zitch-spruce.zip, a spruceOS app folder"
	@echo "make knulli-deploy    copy it into Knulli's Ports folder over ssh (HANDHELD=root@<ip>)"
	@echo "make knulli-shot      run it on a Knulli device from its menu and fetch a screenshot"
	@echo "make knulli-app       package it as target/zitch-knulli.zip, to unpack into Knulli's roms/ports"
	@echo "make bananaos-app     package target/zitch-bananaos.zip for BananaOS's Store"
	@echo "make bananaos-deploy  install it on a BananaOS device through its Store over ssh (HANDHELD=root@<ip>)"
	@echo "make bananaos-shot    run it on a BananaOS device from its menu and fetch a screenshot"
	@echo "make run-sdl      the SDL host on the desktop"
	@echo
	@echo "APP picks the config dir under ~/.config (default $(APP)):"
	@echo "  make run APP=zitch     use a separate database instead of kitch's"
	@echo "Pass other flags with ARGS, e.g."
	@echo "  make run ARGS=\"--api-key-file ~/.itch-key\""

build:
	cargo build

release:
	cargo build --release
	@ls -lh target/release/zitch | awk '{print "target/release/zitch: " $$5}'

run: build
	./target/debug/zitch --app-name $(APP) $(ARGS)

run-verbose: build
	./target/debug/zitch --app-name $(APP) --verbose $(ARGS)

run-handheld: build
	./target/debug/zitch --app-name $(APP) --emulate 640x480 $(ARGS)

run-tv: build
	./target/debug/zitch --app-name $(APP) --fullscreen --minimize-while-playing $(ARGS)

shot: build
	./target/debug/zitch --app-name $(APP) --screenshot $(SHOT) $(if $(SCRIPT),--screenshot-script "$(SCRIPT)") $(ARGS)

shots: build
	for size in 640x480 1280x720 1920x1080; do \
		./target/debug/zitch --app-name $(APP) --emulate $$size --screenshot /tmp/zitch-$$size.png $(if $(SCRIPT),--screenshot-script "$(SCRIPT)") $(ARGS); \
	done

# Screenshot regression: capture every scene, or capture again and compare.
shots-baseline: build
	APP=$(APP) scripts/shots.sh baseline

shots-check: build
	APP=$(APP) scripts/shots.sh check

check: shim-check
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo test

# The shim's desktop GLSL rewrite, run on the host over handheld/glsl-tests
# and the results validated as ES 3.00. Needs gcc and glslangValidator.
GLSL_TEST = target/glsl-test
shim-check:
	@mkdir -p $(GLSL_TEST)
	gcc -O0 -Wall -Wextra -Werror -o $(GLSL_TEST)/glsl-test handheld/glsl-test.c -ldl
	@for src in handheld/glsl-tests/*; do \
		out=$(GLSL_TEST)/$$(basename $$src); \
		$(GLSL_TEST)/glsl-test $$src >$$out || exit 1; \
		glslangValidator $$out >/dev/null || { echo "$$src: rewrite does not compile:"; cat $$out; exit 1; }; \
	done
	@echo "shim-check: $$(ls handheld/glsl-tests | wc -l) shaders ok"

fmt:
	cargo fmt

sync-butler:
	cd $(BUTLER_DIR) && go run ./butlerd/generous rust $(CURDIR)/src/butlerd/types.rs
	rustfmt src/butlerd/types.rs

# itch.io's cover-* icons, in IcoMoon's selection.json format.
# Needs https://github.com/leafo/toiconfont
cover-icons:
	toiconfont -in assets/fonts/itch-covers.json -ttf assets/fonts/itch-covers.ttf

clean:
	cargo clean

# --- Handhelds (muOS) --------------------------------------------------------
# Cross-compiled with the aarch64-linux-gnu-gcc package against the
# firmware's own SDL2, and pushed over ssh into the muOS Applications menu.
# The device address is given per call: HANDHELD=root@<ip>.
HANDHELD ?=
handheld-host:
	@test -n "$(HANDHELD)" || { echo "set HANDHELD=root@<ip> (see handheld/README.md)"; exit 1; }
HANDHELD_TARGET = aarch64-unknown-linux-gnu
HANDHELD_APP = /mnt/mmc/MUOS/application/zitch
SYSROOT = target/handheld-sysroot/lib
# Routes a game's statically linked SDL2 into the firmware's; see handheld/README.md.
SDL_SHIM = target/$(HANDHELD_TARGET)/release/libzitch-sdl.so

# The device's C library, math library, loader and libgcc_s alongside its
# SDL2, so the binary binds to the symbol versions the device has (the
# package's glibc is newer). Only the startup objects come from the package.
handheld-sysroot: handheld-host
	mkdir -p $(SYSROOT)
	scp -q $(HANDHELD):/usr/lib/libSDL2-2.0.so.0.2800.5 \
		$(HANDHELD):/lib/libc.so.6 $(HANDHELD):/lib/libm.so.6 \
		$(HANDHELD):/lib/ld-linux-aarch64.so.1 $(HANDHELD):/lib/libgcc_s.so.1 $(SYSROOT)/
	cp /usr/aarch64-linux-gnu/lib/Scrt1.o /usr/aarch64-linux-gnu/lib/crt1.o \
		/usr/aarch64-linux-gnu/lib/crti.o /usr/aarch64-linux-gnu/lib/crtn.o \
		/usr/aarch64-linux-gnu/lib/libc_nonshared.a $(SYSROOT)/
	ln -sf libSDL2-2.0.so.0.2800.5 $(SYSROOT)/libSDL2.so
	ln -sf libSDL2-2.0.so.0.2800.5 $(SYSROOT)/libSDL2-2.0.so.0
	ln -sf libm.so.6 $(SYSROOT)/libm.so
	ln -sf libgcc_s.so.1 $(SYSROOT)/libgcc_s.so
	echo 'GROUP ( libc.so.6 libc_nonshared.a AS_NEEDED ( ld-linux-aarch64.so.1 ) )' >$(SYSROOT)/libc.so

handheld:
	cargo build --release --target $(HANDHELD_TARGET) --no-default-features --features sdl-host
	aarch64-linux-gnu-gcc -shared -fPIC -O2 -Wall -o $(SDL_SHIM) handheld/sdl-dynapi.c -ldl
	@ls -lh target/$(HANDHELD_TARGET)/release/zitch | awk '{print "target/$(HANDHELD_TARGET)/release/zitch: " $$5}'

# gl4es, a desktop GL to GLES translator, offered to Linux builds as their
# libGL (see handheld/README.md). Built without its constructor so the
# SDL shim can start it once the firmware's context is current, and
# against the device sysroot so it binds to the device's glibc.
GL4ES_REPO = https://github.com/ptitSeb/gl4es.git
GL4ES_REV = ec16bedd8819c475326f4f1a3063772c6d986e06
GL4ES_SRC = target/gl4es-src
HANDHELD_GL4ES ?= target/handheld-gl4es
handheld-gl4es: $(HANDHELD_GL4ES)/libGL.so.1
$(HANDHELD_GL4ES)/libGL.so.1:
	rm -rf $(GL4ES_SRC)
	git init -q $(GL4ES_SRC)
	cd $(GL4ES_SRC) && git fetch -q --depth 1 $(GL4ES_REPO) $(GL4ES_REV) && git checkout -q FETCH_HEAD
	cmake -S $(GL4ES_SRC) -B $(GL4ES_SRC)/build -DCMAKE_BUILD_TYPE=Release \
		-DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR=aarch64 \
		-DCMAKE_C_COMPILER=aarch64-linux-gnu-gcc \
		-DNOX11=ON -DNOEGL=ON -DNO_INIT_CONSTRUCTOR=ON -DDEFAULT_ES=2 \
		-DCMAKE_SHARED_LINKER_FLAGS="-L$(CURDIR)/$(SYSROOT) -Wl,-rpath-link,$(CURDIR)/$(SYSROOT)"
	cmake --build $(GL4ES_SRC)/build -j$$(nproc)
	mkdir -p $(HANDHELD_GL4ES)
	aarch64-linux-gnu-strip -o $(HANDHELD_GL4ES)/libGL.so.1 $(GL4ES_SRC)/lib/libGL.so.1
	cp $(HANDHELD_GL4ES)/libGL.so.1 $(HANDHELD_GL4ES)/libOpenGL.so.0
	cp $(GL4ES_SRC)/LICENSE $(HANDHELD_GL4ES)/gl4es.LICENSE
	@ls -lh $(HANDHELD_GL4ES)/libGL.so.1 | awk '{print "$(HANDHELD_GL4ES)/libGL.so.1: " $$5}'

# LÖVE for the device. muOS has no runtime of its own: the binaries ride
# inside whichever bundled app is written in LÖVE, and those move between
# releases, so itch hosts muOS's build as a redist (see itch-redists).
HANDHELD_LOVE_URL = https://broth.itch.zone/itch-redists/love-muos-11.5-arm64-linux/_1/archive/default
HANDHELD_LOVE ?= target/handheld-love
# The files in that build. A new build ships only after someone checks it
# and updates the build number and these md5s.
HANDHELD_LOVE_FILES = \
	love 3aac90fe8a035e7c9d36d88ac948cabd \
	libs/liblove-11.5.so ed09397d6f061c2ae346559d9534c23a \
	libs/libluajit-5.1.so.2 4256a24e2675e8a36da4e0859ed8cafd \
	love.LICENSE 9643614bb2e63f0649ab5b2ec7143281 \
	luajit.LICENSE a2c43bf4a9ea63755af2131b0ae59ff3
$(HANDHELD_LOVE)/love:
	rm -rf $(HANDHELD_LOVE)
	mkdir -p $(HANDHELD_LOVE)
	curl -sSfL -o $(HANDHELD_LOVE)/love.zip $(HANDHELD_LOVE_URL)
	cd $(HANDHELD_LOVE) && unzip -q love.zip && rm love.zip
	@set -- $(HANDHELD_LOVE_FILES); while [ $$# -ge 2 ]; do \
		echo "$$2  $(HANDHELD_LOVE)/$$1" | md5sum -c --quiet \
		|| { echo "error: $$1 from $(HANDHELD_LOVE_URL) does not match HANDHELD_LOVE_FILES." >&2; \
			rm -rf $(HANDHELD_LOVE); exit 1; }; \
		shift 2; \
	done
	chmod +x $(HANDHELD_LOVE)/love

handheld-love: $(HANDHELD_LOVE)/love

# LÖVE's libtheoradec.so.1, which muOS Supernova replaced with libtheora
# 1.2's libtheoradec.so.2: the decoder from libtheora 1.1.1's source, put in
# LÖVE's libs. Debian's build links libcairo, which the firmware lacks.
# libogg supplies only headers. The loop flag covers an out-of-bounds read in
# decode.c that newer gcc would otherwise optimise on.
THEORA_URL = https://downloads.xiph.org/releases/theora/libtheora-1.1.1.tar.bz2
THEORA_SHA256 = b6ae1ee2fa3d42ac489287d3ec34c5885730b1296f0801ae577a35193d3affbc
OGG_URL = https://downloads.xiph.org/releases/ogg/libogg-1.3.5.tar.gz
OGG_SHA256 = 0eb4b4b9420a0f51db142ba3f9c64b333f826532dc0f48c6410ae51f4799b664
THEORA_SRC = target/theora-src
THEORA_DEC = apiwrapper bitpack decapiwrapper decinfo decode dequant fragment huffdec idct info internal quant state
HANDHELD_THEORA ?= target/handheld-theora
$(HANDHELD_THEORA)/libtheoradec.so.1:
	rm -rf $(THEORA_SRC) $(HANDHELD_THEORA)
	mkdir -p $(THEORA_SRC) $(HANDHELD_THEORA)
	curl -sSfL -o $(THEORA_SRC)/theora.tar.bz2 $(THEORA_URL)
	curl -sSfL -o $(THEORA_SRC)/ogg.tar.gz $(OGG_URL)
	printf '%s  %s\n' $(THEORA_SHA256) $(THEORA_SRC)/theora.tar.bz2 $(OGG_SHA256) $(THEORA_SRC)/ogg.tar.gz | sha256sum -c --quiet \
		|| { echo "error: libtheora or libogg source does not match its SHA256." >&2; rm -rf $(THEORA_SRC); exit 1; }
	tar -xjf $(THEORA_SRC)/theora.tar.bz2 -C $(THEORA_SRC) --strip-components=1
	mkdir -p $(THEORA_SRC)/ogg-include
	tar -xzf $(THEORA_SRC)/ogg.tar.gz -C $(THEORA_SRC)/ogg-include --strip-components=2 \
		libogg-1.3.5/include/ogg/ogg.h libogg-1.3.5/include/ogg/os_types.h
	printf '%s\n' '#include <stdint.h>' \
		'typedef int16_t ogg_int16_t; typedef uint16_t ogg_uint16_t;' \
		'typedef int32_t ogg_int32_t; typedef uint32_t ogg_uint32_t;' \
		'typedef int64_t ogg_int64_t; typedef uint64_t ogg_uint64_t;' >$(THEORA_SRC)/ogg-include/ogg/config_types.h
	aarch64-linux-gnu-gcc -shared -fPIC -O2 -w -fno-aggressive-loop-optimizations \
		-I$(THEORA_SRC)/include -I$(THEORA_SRC)/ogg-include -L$(SYSROOT) \
		-Wl,-soname,libtheoradec.so.1 -Wl,--version-script=$(THEORA_SRC)/lib/Version_script-dec \
		-o $(THEORA_SRC)/libtheoradec.so.1 $(THEORA_DEC:%=$(THEORA_SRC)/lib/%.c)
	aarch64-linux-gnu-strip -o $(HANDHELD_THEORA)/libtheoradec.so.1 $(THEORA_SRC)/libtheoradec.so.1
	cp $(THEORA_SRC)/COPYING $(HANDHELD_THEORA)/theora.LICENSE

# The list icon mux_launch.sh names with ICON:, for the active theme's glyph
# dir. Jacaranda themes use 26x26 grayscale+alpha PNGs (color type 4, not
# RGBA); Andromeda themes use 80x80 black-filled SVGs. Both are deployed and
# the theme ignores the other. Box/grid catalogue art (GRID:) is a follow-up.
HANDHELD_GLYPH = target/zitch-glyph.png
HANDHELD_GLYPH_SVG = target/zitch-glyph.svg
HANDHELD_GLYPH_DIR = /mnt/mmc/MUOS/theme/MustardOS/glyph/muxapp
$(HANDHELD_GLYPH): handheld/glyph.svg
	rsvg-convert -w 26 -h 26 $< | magick png:- -colorspace Gray -define png:color-type=4 $@
$(HANDHELD_GLYPH_SVG): handheld/glyph.svg
	sed 's|<svg |<svg width="80" height="80" |' $< >$@

handheld-glyph: $(HANDHELD_GLYPH) $(HANDHELD_GLYPH_SVG)

handheld-deploy: handheld-host handheld $(HANDHELD_LOVE)/love $(HANDHELD_THEORA)/libtheoradec.so.1 $(HANDHELD_GL4ES)/libGL.so.1 $(HANDHELD_GLYPH) $(HANDHELD_GLYPH_SVG)
	ssh $(HANDHELD) 'mkdir -p $(HANDHELD_APP)/libs $(HANDHELD_APP)/gl4es'
	scp -q $(HANDHELD_GL4ES)/libGL.so.1 $(HANDHELD_GL4ES)/libOpenGL.so.0 $(HANDHELD):$(HANDHELD_APP)/gl4es/
	scp -q target/$(HANDHELD_TARGET)/release/zitch $(SDL_SHIM) handheld/mux_launch.sh \
		$(HANDHELD_LOVE)/love $(HANDHELD_LOVE)/love.LICENSE $(HANDHELD_LOVE)/luajit.LICENSE $(HANDHELD):$(HANDHELD_APP)/
	scp -q $(HANDHELD_LOVE)/libs/* $(HANDHELD_THEORA)/libtheoradec.so.1 $(HANDHELD):$(HANDHELD_APP)/libs/
	scp -q $(HANDHELD_GLYPH) $(HANDHELD):$(HANDHELD_GLYPH_DIR)/zitch.png
	scp -q $(HANDHELD_GLYPH_SVG) $(HANDHELD):$(HANDHELD_GLYPH_DIR)/zitch.svg

# The frontend's handoff files, which Andromeda moved out of /tmp. /run/muos
# exists on Jacaranda too, so ask the launch script which names it uses.
MUOS_GO = if grep -q /tmp/rom_go /opt/muos/script/mux/launch.sh 2>/dev/null; then APP_GO=/tmp/app_go; ACT_GO=/tmp/act_go; SAFE_QUIT=/tmp/safe_quit; else APP_GO=/run/muos/application; ACT_GO=/run/muos/action; SAFE_QUIT=/run/muos/safe_quit; fi

# What a device screenshot run shares, around a firmware's launch
# snippet $(1) on the app dir $(2): write the args file, launch, wait for
# zitch to start (a minute at most, in case the launch never happens) and
# finish, clear the args file either way, print the log.
define SHOT_RUN
cat > $(2)/args; rm -f /tmp/zitch.png; $(1); n=0; while [ ! -f /tmp/zitch.png ] && [ -z "$$(pidof zitch)" ] && [ $$n -lt 120 ]; do sleep 0.5; n=$$((n+1)); done; while pidof zitch >/dev/null; do sleep 0.5; done; rm -f $(2)/args; cat $(2)/zitch.log
endef

# Launch through the muOS frontend (which it kills to get the screen, as a
# menu pick would), wait for the screenshot, fetch it to /tmp/zitch-handheld.png.
# The frontend spins until safe_quit exists, so the kill must be followed by one.
MUOS_LAUNCH = $(MUOS_GO); echo $(HANDHELD_APP) > $$APP_GO; echo app > $$ACT_GO; kill -9 $$(pidof muxfrontend); touch $$SAFE_QUIT
handheld-shot: handheld-deploy
	echo "--screenshot /tmp/zitch.png $(ARGS)" | ssh $(HANDHELD) '$(call SHOT_RUN,$(MUOS_LAUNCH),$(HANDHELD_APP))'
	scp -q $(HANDHELD):/tmp/zitch.png /tmp/zitch-handheld.png
	@echo /tmp/zitch-handheld.png

# butler for the device, from broth's linux-arm64-head channel (the
# versioned linux-arm64 channel lags master). A butler cross-built from a
# checkout can be put at this path instead and is used as is.
HANDHELD_BUTLER ?= target/handheld-butler
$(HANDHELD_BUTLER)/butler:
	mkdir -p $(HANDHELD_BUTLER)
	curl -sSfL -o $(HANDHELD_BUTLER)/butler.zip https://broth.itch.zone/butler/linux-arm64-head/LATEST/archive/default
	cd $(HANDHELD_BUTLER) && unzip -oq butler.zip && rm butler.zip
	chmod +x $(HANDHELD_BUTLER)/butler

# The files every package carries: the binary, the SDL shim, butler, LÖVE and gl4es.
STAGE = target/handheld-stage
handheld-stage: handheld $(HANDHELD_BUTLER)/butler $(HANDHELD_LOVE)/love $(HANDHELD_THEORA)/libtheoradec.so.1 $(HANDHELD_GL4ES)/libGL.so.1
	rm -rf $(STAGE)
	mkdir -p $(STAGE)/libs $(STAGE)/gl4es $(STAGE)/licenses
	cp $(HANDHELD_GL4ES)/libGL.so.1 $(HANDHELD_GL4ES)/libOpenGL.so.0 $(STAGE)/gl4es/
	cp $(HANDHELD_GL4ES)/gl4es.LICENSE $(STAGE)/licenses/
	cp target/$(HANDHELD_TARGET)/release/zitch $(SDL_SHIM) \
		$(HANDHELD_BUTLER)/butler $(HANDHELD_BUTLER)/7z.so $(HANDHELD_BUTLER)/libc7zip.so \
		$(HANDHELD_LOVE)/love $(STAGE)/
	cp $(HANDHELD_LOVE)/libs/* $(HANDHELD_THEORA)/libtheoradec.so.1 $(STAGE)/libs/
	cp LICENSE $(STAGE)/licenses/zitch.LICENSE
	cp handheld/licenses/butler.LICENSE $(STAGE)/licenses/
	cp $(HANDHELD_LOVE)/love.LICENSE $(HANDHELD_LOVE)/luajit.LICENSE $(HANDHELD_THEORA)/theora.LICENSE $(STAGE)/licenses/
	cp assets/prompts/LICENSE-kenney.txt $(STAGE)/licenses/kenney.LICENSE
	chmod +x $(STAGE)/zitch $(STAGE)/butler $(STAGE)/love

# A muOS application archive: a zip holding the app folder, which the
# Archive Manager unpacks into the Applications menu (see handheld/README.md).
MUXAPP = target/zitch.muxapp
handheld-muxapp: handheld-stage
	rm -rf target/muxapp $(MUXAPP)
	mkdir -p target/muxapp
	cp -r $(STAGE) target/muxapp/zitch
	cp handheld/mux_launch.sh target/muxapp/zitch/
	chmod +x target/muxapp/zitch/mux_launch.sh
	cd target/muxapp && zip -rq ../zitch.muxapp zitch
	@ls -lh $(MUXAPP) | awk '{print "$(MUXAPP): " $$5}'

# A PortMaster port: the launch script beside a folder of the same name.
# PortMaster expects the binary named for its architecture.
PORT = target/zitch.zip
PORT_SCRIPT = itch.io.sh
PORT_DIR = handheld/portmaster
handheld-port: handheld-stage
	rm -rf target/port $(PORT)
	mkdir -p target/port
	cp -r $(STAGE) target/port/zitch
	mv target/port/zitch/zitch target/port/zitch/zitch.aarch64
	cp $(PORT_DIR)/$(PORT_SCRIPT) target/port/
	cp $(PORT_DIR)/port.json $(PORT_DIR)/README.md $(PORT_DIR)/gameinfo.xml target/port/
	cp $(PORT_DIR)/screenshot.png target/port/zitch/
	chmod +x target/port/$(PORT_SCRIPT)
	cd target/port && zip -rq ../zitch.zip .
	@ls -lh $(PORT) | awk '{print "$(PORT): " $$5}'

# harbourmaster is PortMaster's installer, so the port lands where a
# catalog install would.
PORTMASTER_DIR = /mnt/mmc/MUOS/PortMaster
handheld-port-install: handheld-host handheld-port
	scp -q $(PORT) $(HANDHELD):/tmp/zitch.zip
	ssh $(HANDHELD) 'cd $(PORTMASTER_DIR) && PATH=/opt/python/bin:$$PATH LD_LIBRARY_PATH=/opt/python/lib ./harbourmaster --quiet --no-check install /tmp/zitch.zip; status=$$?; rm -f /tmp/zitch.zip; exit $$status'

# --- spruceOS ----------------------------------------------------------------
# The same binary: spruce overlays glibc 2.38 and an SDL2 with the same
# soname on the stock rootfs. A spruce app is a folder under App/ on the
# card with a manifest, an icon and a launch script (see handheld/README.md).
SPRUCE_APP = /mnt/SDCARD/App/zitch
SPRUCE_DIR = handheld/spruce
# The menu's app icons are 70x70 PNGs in the SPRUCE theme's gold.
SPRUCE_ICON = target/zitch-spruce-icon.png
$(SPRUCE_ICON): handheld/glyph.svg
	sed 's|fill="#000"|fill="#d7b45f"|' $< | rsvg-convert -w 70 -h 70 -o $@

spruce-icon: $(SPRUCE_ICON)

spruce-deploy: handheld-host handheld-stage $(SPRUCE_ICON)
	ssh $(HANDHELD) 'mkdir -p $(SPRUCE_APP)'
	scp -q -r $(STAGE)/* $(SPRUCE_DIR)/launch.sh $(SPRUCE_DIR)/config.json $(HANDHELD):$(SPRUCE_APP)/
	scp -q $(SPRUCE_ICON) $(HANDHELD):$(SPRUCE_APP)/itch.png

# Launch it the way a menu pick does: write the command file and end the
# menu, which must be up (principal.sh runs the file and restarts the menu
# after); fetch the screenshot to /tmp/zitch-spruce.png.
SPRUCE_LAUNCH = pid=$$(pidof MainUI) || { echo "the spruce menu is not running"; exit 1; }; echo "cd $(SPRUCE_APP); ./launch.sh" > /tmp/cmd_to_run.sh; chmod +x /tmp/cmd_to_run.sh; kill $$pid
spruce-shot: spruce-deploy
	echo "--screenshot /tmp/zitch.png $(ARGS)" | ssh $(HANDHELD) '$(call SHOT_RUN,$(SPRUCE_LAUNCH),$(SPRUCE_APP))'
	scp -q $(HANDHELD):/tmp/zitch.png /tmp/zitch-spruce.png
	@echo /tmp/zitch-spruce.png

# The app folder as a zip to unpack into App/ on the card.
SPRUCE_ZIP = target/zitch-spruce.zip
spruce-app: handheld-stage $(SPRUCE_ICON)
	rm -rf target/spruce-app $(SPRUCE_ZIP)
	mkdir -p target/spruce-app
	cp -r $(STAGE) target/spruce-app/zitch
	cp $(SPRUCE_DIR)/launch.sh $(SPRUCE_DIR)/config.json target/spruce-app/zitch/
	cp $(SPRUCE_ICON) target/spruce-app/zitch/itch.png
	chmod +x target/spruce-app/zitch/launch.sh
	cd target/spruce-app && zip -rq ../zitch-spruce.zip zitch
	@ls -lh $(SPRUCE_ZIP) | awk '{print "$(SPRUCE_ZIP): " $$5}'

# The menu picture on BananaOS and Knulli: the glyph in white on itch.io red.
HANDHELD_TILE = target/zitch-tile.png
# ImageMagick 6 has no magick command.
MAGICK ?= $(shell command -v magick || echo convert)
$(HANDHELD_TILE): handheld/glyph.svg
	sed 's|fill="#000"|fill="#fff"|' $< | rsvg-convert -w 1024 -h 1024 \
		| $(MAGICK) png:- -trim +repage -resize 360x360 -background '#fa5c5c' -gravity center -extent 512x512 $@

# --- Knulli ------------------------------------------------------------------
# The same binary: Knulli's glibc (2.40) and SDL2 (2.32) are newer than the
# muOS sysroot's. zitch is a Ports entry: a script in roms/ports that
# EmulationStation lists, with the app folder beside it.
KNULLI_PORTS = /userdata/roms/ports
KNULLI_APP = $(KNULLI_PORTS)/zitch
KNULLI_SCRIPT = $(KNULLI_PORTS)/itch.io.sh
KNULLI_DIR = handheld/knulli
# EmulationStation's local web API, which reads the Ports folder again.
KNULLI_ES = curl -sf -m 10 http://localhost:1234

knulli-deploy: handheld-host handheld-stage $(HANDHELD_TILE)
	ssh $(HANDHELD) 'mkdir -p $(KNULLI_APP)'
	scp -q -r $(STAGE)/* $(KNULLI_DIR)/gamelist.xml $(HANDHELD):$(KNULLI_APP)/
	scp -q $(HANDHELD_TILE) $(HANDHELD):$(KNULLI_APP)/itch.io.png
	scp -q $(KNULLI_DIR)/itch.io.sh $(HANDHELD):$(KNULLI_SCRIPT)
	ssh $(HANDHELD) '$(KNULLI_ES)/reloadgames >/dev/null || echo "EmulationStation did not reload; restart it to list itch.io"'

# Launch it the way a menu pick does, through EmulationStation's web API;
# fetch the screenshot to /tmp/zitch-knulli.png. A launch that arrives
# while the reload above is still going is accepted and dropped, so ask
# until zitch is up.
KNULLI_LAUNCH = t=0; until pidof zitch >/dev/null; do [ $$t -lt 5 ] || { echo "EmulationStation did not launch it"; exit 1; }; $(KNULLI_ES)/launch -X POST -d $(KNULLI_SCRIPT) >/dev/null; sleep 3; t=$$((t+1)); done
knulli-shot: knulli-deploy
	echo "--screenshot /tmp/zitch.png $(ARGS)" | ssh $(HANDHELD) '$(call SHOT_RUN,$(KNULLI_LAUNCH),$(KNULLI_APP))'
	scp -q $(HANDHELD):/tmp/zitch.png /tmp/zitch-knulli.png
	@echo /tmp/zitch-knulli.png

# The Ports entry and its folder as a zip to unpack into roms/ports.
KNULLI_ZIP = target/zitch-knulli.zip
knulli-app: handheld-stage $(HANDHELD_TILE)
	rm -rf target/knulli-app $(KNULLI_ZIP)
	mkdir -p target/knulli-app
	cp -r $(STAGE) target/knulli-app/zitch
	cp $(KNULLI_DIR)/gamelist.xml target/knulli-app/zitch/
	cp $(HANDHELD_TILE) target/knulli-app/zitch/itch.io.png
	cp $(KNULLI_DIR)/itch.io.sh target/knulli-app/
	chmod +x target/knulli-app/itch.io.sh
	cd target/knulli-app && zip -rq ../zitch-knulli.zip itch.io.sh zitch
	@ls -lh $(KNULLI_ZIP) | awk '{print "$(KNULLI_ZIP): " $$5}'

# --- BananaOS ----------------------------------------------------------------
# The same binary: BananaOS's glibc (2.41) and SDL2 (2.32) are newer than
# the muOS sysroot's. zitch is a Store app: the Store unpacks the app
# folder into /data/store/apps and writes its tile on the Apps shelf, which
# /usr/libexec/banana/run-store-app runs (see handheld/README.md).
BANANA_APP = /data/store/apps/zitch
BANANA_TILE = /data/store/tiles/itch.io.sh
BANANA_DIR = handheld/bananaos
# dropbear has no sftp-server, so scp speaks the legacy protocol.
BANANA_SCP = scp -O -q

# LÖVE's libmodplug, which muOS has and BananaOS doesn't: Debian's arm64
# build (glibc 2.29 at most, needs only libstdc++), put in LÖVE's libs.
# Public domain.
MODPLUG_DEB_URL = https://deb.debian.org/debian/pool/main/libm/libmodplug/libmodplug1_0.8.9.0-3_arm64.deb
MODPLUG_DEB_SHA256 = 31562caee099234947a228d6392156495b10f4b1960182e419554fe58ee50402
HANDHELD_MODPLUG ?= target/handheld-modplug
$(HANDHELD_MODPLUG)/libmodplug.so.1:
	rm -rf $(HANDHELD_MODPLUG)
	mkdir -p $(HANDHELD_MODPLUG)/deb
	curl -sSfL -o $(HANDHELD_MODPLUG)/deb/modplug.deb $(MODPLUG_DEB_URL)
	echo "$(MODPLUG_DEB_SHA256)  $(HANDHELD_MODPLUG)/deb/modplug.deb" | sha256sum -c --quiet \
		|| { echo "error: $(MODPLUG_DEB_URL) does not match MODPLUG_DEB_SHA256." >&2; rm -rf $(HANDHELD_MODPLUG); exit 1; }
	cd $(HANDHELD_MODPLUG)/deb && ar x modplug.deb data.tar.xz && tar -xJf data.tar.xz ./usr/lib/aarch64-linux-gnu/libmodplug.so.1.0.0
	cp $(HANDHELD_MODPLUG)/deb/usr/lib/aarch64-linux-gnu/libmodplug.so.1.0.0 $(HANDHELD_MODPLUG)/libmodplug.so.1
	rm -rf $(HANDHELD_MODPLUG)/deb

# The app folder as a zip for the Store, with app.json saying how it is
# laid out. The Store writes the folder's VERSION from the release's tag.
BANANA_ZIP = target/zitch-bananaos.zip
bananaos-app: handheld-stage $(HANDHELD_MODPLUG)/libmodplug.so.1 $(HANDHELD_TILE)
	rm -rf target/bananaos-app $(BANANA_ZIP)
	mkdir -p target/bananaos-app
	cp -r $(STAGE) target/bananaos-app/zitch
	cp $(HANDHELD_MODPLUG)/libmodplug.so.1 target/bananaos-app/zitch/libs/
	cp $(BANANA_DIR)/launch.sh $(BANANA_DIR)/app.json target/bananaos-app/zitch/
	cp $(HANDHELD_TILE) target/bananaos-app/zitch/itch.io.png
	chmod +x target/bananaos-app/zitch/launch.sh
	cd target/bananaos-app && zip -rq ../zitch-bananaos.zip zitch
	@ls -lh $(BANANA_ZIP) | awk '{print "$(BANANA_ZIP): " $$5}'

# The Store's package manager installs the zip, from a catalog that names
# the uploaded file, so a deploy lands as a Store install does. It swaps
# the folder in, and a running zitch keeps the old build until restarted.
# --version installs over the same version.
BANANA_TMP = /data/zitch-deploy
BANANA_VERSION = $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
BANANA_STORE = RNDS_STORE_PLATFORM=banana RNDS_STORE_DATA=$(BANANA_TMP) /usr/share/banana/apps/store/rocknixds-store
bananaos-deploy: handheld-host bananaos-app
	ssh $(HANDHELD) 'rm -rf $(BANANA_TMP) && mkdir -p $(BANANA_TMP)'
	$(BANANA_SCP) $(BANANA_ZIP) $(HANDHELD):$(BANANA_TMP)/zitch.zip
	printf '{"schema":1,"apps":[{"id":"zitch","name":"itch.io","release":{"url":"file://%s/zitch.zip","version":"%s","sha256":"%s"}}]}' \
		$(BANANA_TMP) $(BANANA_VERSION) $$(sha256sum $(BANANA_ZIP) | cut -d" " -f1) \
		| ssh $(HANDHELD) 'cat > $(BANANA_TMP)/catalog.json; $(BANANA_STORE) install zitch --version $(BANANA_VERSION); status=$$?; rm -rf $(BANANA_TMP); \
		pidof zitch >/dev/null && echo "zitch is running the old build until restarted"; exit $$status'

# Launch it the way a menu pick does: banana-ui starts the entry whose path
# is written to /run/banana/launch (its hook for testing over ssh); fetch
# the screenshot to /tmp/zitch-bananaos.png.
BANANA_LAUNCH = pidof banana-ui >/dev/null || { echo "the BananaOS menu is not running"; exit 1; }; echo $(BANANA_TILE) > /run/banana/launch
bananaos-shot: bananaos-deploy
	echo "--screenshot /tmp/zitch.png $(ARGS)" | ssh $(HANDHELD) '$(call SHOT_RUN,$(BANANA_LAUNCH),$(BANANA_APP))'
	$(BANANA_SCP) $(HANDHELD):/tmp/zitch.png /tmp/zitch-bananaos.png
	@echo /tmp/zitch-bananaos.png

# SDL2's jump table order on Linux, which the shim checks a game's stubs
# against and uses to name the slots that have none.
handheld-sdl-procs:
	set -o pipefail; \
	curl -sSf https://raw.githubusercontent.com/libsdl-org/SDL/SDL2/src/dynapi/SDL_dynapi_procs.h \
		| aarch64-linux-gnu-gcc -E -P -x c -D__LINUX__=1 -DHAVE_STDIO_H=1 -D'SDL_DYNAPI_PROC(rc,fn,params,args,ret)=fn' - \
		| grep '^SDL_' \
		| { printf '/* SDL2'"'"'s jump table order on Linux, from src/dynapi/SDL_dynapi_procs.h\n   on the SDL2 branch. Regenerate with `make handheld-sdl-procs`. */\nstatic const char *const UPSTREAM[] = {\n'; sed 's/.*/    "&",/'; echo '};'; } >handheld/sdl-dynapi-procs.h.new \
		&& test "$$(grep -c '^    \"SDL_' handheld/sdl-dynapi-procs.h.new)" -ge 800 \
		&& mv handheld/sdl-dynapi-procs.h.new handheld/sdl-dynapi-procs.h \
		|| { rm -f handheld/sdl-dynapi-procs.h.new; exit 1; }
	@grep -c '^    "' handheld/sdl-dynapi-procs.h

# The SDL host on the desktop, for checking it before a device round trip.
run-sdl: 
	cargo run --no-default-features --features sdl-host -- --app-name $(APP) $(ARGS)
