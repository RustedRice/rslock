# rslock - simple screen locker
#
#   make && sudo make install
#
# install doesn't build: run make as yourself first, so cargo never runs as
# root and target/ stays yours.

PREFIX = /usr/local
MANPREFIX = $(PREFIX)/share/man
DOCPREFIX = $(PREFIX)/share/doc/rslock
CARGO = cargo

BIN = target/release/rslock

all:
	$(CARGO) build --release

test:
	$(CARGO) test

clean:
	$(CARGO) clean

# rslock has to be setuid root: it reads the shadow entry and turns off the
# OOM killer for itself before dropping to nobody.
install:
	@test -x $(BIN) || { echo "$(BIN) is missing: run make first" >&2; exit 1; }
	install -d $(DESTDIR)$(PREFIX)/bin $(DESTDIR)$(MANPREFIX)/man1 $(DESTDIR)$(DOCPREFIX)
	install -o root -m 4755 $(BIN) $(DESTDIR)$(PREFIX)/bin/rslock
	sed 's#/usr/local/share/doc/rslock#$(DOCPREFIX)#' rslock.1 > $(DESTDIR)$(MANPREFIX)/man1/rslock.1
	chmod 644 $(DESTDIR)$(MANPREFIX)/man1/rslock.1
	install -m 644 rslock.toml $(DESTDIR)$(DOCPREFIX)/rslock.toml

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/rslock $(DESTDIR)$(MANPREFIX)/man1/rslock.1
	rm -rf $(DESTDIR)$(DOCPREFIX)

.PHONY: all test clean install uninstall
