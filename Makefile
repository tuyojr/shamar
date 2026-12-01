.PHONY: install

install:
	test "$$(id -u)" = 0
	install -Dm755 target/release/shamar /usr/bin/shamar
	install -Dm755 target/release/shamar-service /usr/bin/shamar-service
	install -Dm755 target/release/shamar-admin /usr/bin/shamar-admin
	install -Dm644 packaging/pam/shamar /etc/pam.d/shamar
	install -Dm644 packaging/systemd/shamar.service /usr/lib/systemd/system/shamar.service
	install -Dm644 packaging/shamar.desktop /usr/share/applications/shamar.desktop
	install -Dm644 shamar.png /usr/share/icons/hicolor/512x512/apps/shamar.png
	/usr/bin/shamar-admin init
	if [ -n "$${SUDO_USER:-}" ] && [ "$$SUDO_USER" != root ]; then usermod -aG shamar "$$SUDO_USER"; fi
	systemctl daemon-reload
	systemctl enable --now shamar.service
