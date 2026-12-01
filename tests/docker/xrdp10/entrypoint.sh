#!/bin/sh
# Startar dbus, xrdp-sesman och xrdp (xrdp i förgrunden).
set -e
rm -f /run/dbus/pid /run/xrdp/xrdp.pid /run/xrdp/xrdp-sesman.pid
mkdir -p /run/dbus /run/xrdp
dbus-daemon --system --fork
/usr/sbin/xrdp-sesman
exec /usr/sbin/xrdp --nodaemon
