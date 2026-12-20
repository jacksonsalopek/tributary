PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
SYSTEMD_USER_DIR ?= $(PREFIX)/lib/systemd/user
DESTDIR ?=
PROFILE ?= release
USER_DATADIR = $(or $(XDG_DATA_HOME),$(HOME)/.local/share)
USER_PATHS = PREFIX="$(HOME)/.local" DATADIR="$(USER_DATADIR)" SYSTEMD_USER_DIR="$(USER_DATADIR)/systemd/user" USER_INSTALL=1

.PHONY: all install install-app install-gui install-native
all:
	cargo build --locked --profile "$(PROFILE)"

install: install-app install-native

.PHONY: install-user uninstall-user refresh-gui
install-user: all
	$(MAKE) install $(USER_PATHS)
	@if test -z "$(DESTDIR)" && command -v systemctl >/dev/null; then systemctl --user daemon-reload; fi

refresh-gui:
	@test -z "$(DESTDIR)" || { echo 'Use install-user for a staged install.' >&2; exit 1; }
	cargo build --locked --release -p tributary --target-dir target
	$(MAKE) install-gui $(USER_PATHS) PROFILE=release
	scripts/restart-gui.sh

uninstall-user:
	$(MAKE) uninstall $(USER_PATHS)
	@if test -z "$(DESTDIR)" && command -v systemctl >/dev/null; then systemctl --user daemon-reload; fi

install-app: install-gui
	install -Dm755 "target/$(PROFILE)/tributaryd" "$(DESTDIR)$(BINDIR)/tributaryd"
	install -Dm755 "target/$(PROFILE)/tributaryctl" "$(DESTDIR)$(BINDIR)/tributaryctl"

install-gui:
	@set -eu; mkdir -p "$(DESTDIR)$(BINDIR)"; \
	tmp=$$(mktemp "$(DESTDIR)$(BINDIR)/.tributary.XXXXXXXX"); \
	trap 'rm -f "$$tmp"' EXIT; \
	install -m755 "target/$(PROFILE)/tributary" "$$tmp"; \
	cmp "target/$(PROFILE)/tributary" "$$tmp"; \
	mv -fT "$$tmp" "$(DESTDIR)$(BINDIR)/tributary"
	install -Dm755 data/tributary-launch "$(DESTDIR)$(BINDIR)/tributary-launch"
	install -Dm644 data/audio.fluid.Tributary.desktop "$(DESTDIR)$(DATADIR)/applications/audio.fluid.Tributary.desktop"
ifeq ($(USER_INSTALL),1)
	# Desktop launchers may have a different PATH from the user's shell.
	sed -i 's|^Exec=tributary-launch|Exec="$(BINDIR)/tributary-launch"|' "$(DESTDIR)$(DATADIR)/applications/audio.fluid.Tributary.desktop"
endif
	install -Dm644 data/audio.fluid.Tributary.metainfo.xml "$(DESTDIR)$(DATADIR)/metainfo/audio.fluid.Tributary.metainfo.xml"
	install -Dm644 data/audio.fluid.Tributary.svg "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/audio.fluid.Tributary.svg"

install-native:
	install -d "$(DESTDIR)$(DATADIR)/dbus-1/services" "$(DESTDIR)$(SYSTEMD_USER_DIR)"
	sed 's|@BINDIR@|$(BINDIR)|g' data/audio.fluid.Tributary.Daemon.service.in > "$(DESTDIR)$(DATADIR)/dbus-1/services/audio.fluid.Tributary.Daemon.service"
	sed 's|@BINDIR@|$(BINDIR)|g' data/tributaryd.service.in > "$(DESTDIR)$(SYSTEMD_USER_DIR)/tributaryd.service"

.PHONY: uninstall
uninstall:
	$(RM) "$(DESTDIR)$(BINDIR)/tributary" "$(DESTDIR)$(BINDIR)/tributaryd" "$(DESTDIR)$(BINDIR)/tributaryctl" "$(DESTDIR)$(BINDIR)/tributary-launch"
	$(RM) "$(DESTDIR)$(DATADIR)/applications/audio.fluid.Tributary.desktop" "$(DESTDIR)$(DATADIR)/metainfo/audio.fluid.Tributary.metainfo.xml"
	$(RM) "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/audio.fluid.Tributary.svg" "$(DESTDIR)$(DATADIR)/dbus-1/services/audio.fluid.Tributary.Daemon.service"
	$(RM) "$(DESTDIR)$(SYSTEMD_USER_DIR)/tributaryd.service"
