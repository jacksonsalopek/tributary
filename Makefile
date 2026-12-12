PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
DATADIR ?= $(PREFIX)/share
SYSTEMD_USER_DIR ?= $(PREFIX)/lib/systemd/user
DESTDIR ?=
PROFILE ?= release

.PHONY: all install install-app install-native
all:
	cargo build --locked --profile "$(PROFILE)"

install: install-app install-native

install-app:
	install -Dm755 "target/$(PROFILE)/tributary" "$(DESTDIR)$(BINDIR)/tributary"
	install -Dm755 "target/$(PROFILE)/tributaryd" "$(DESTDIR)$(BINDIR)/tributaryd"
	install -Dm755 "target/$(PROFILE)/tributaryctl" "$(DESTDIR)$(BINDIR)/tributaryctl"
	install -Dm755 data/tributary-launch "$(DESTDIR)$(BINDIR)/tributary-launch"
	install -Dm644 data/audio.fluid.Tributary.desktop "$(DESTDIR)$(DATADIR)/applications/audio.fluid.Tributary.desktop"
	install -Dm644 data/audio.fluid.Tributary.metainfo.xml "$(DESTDIR)$(DATADIR)/metainfo/audio.fluid.Tributary.metainfo.xml"
	install -Dm644 data/audio.fluid.Tributary.svg "$(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/audio.fluid.Tributary.svg"

install-native:
	install -d "$(DESTDIR)$(DATADIR)/dbus-1/services" "$(DESTDIR)$(SYSTEMD_USER_DIR)"
	sed 's|@BINDIR@|$(BINDIR)|g' data/audio.fluid.Tributary.Daemon.service.in > "$(DESTDIR)$(DATADIR)/dbus-1/services/audio.fluid.Tributary.Daemon.service"
	sed 's|@BINDIR@|$(BINDIR)|g' data/tributaryd.service.in > "$(DESTDIR)$(SYSTEMD_USER_DIR)/tributaryd.service"
