#!/bin/sh
# Skapar KeePass-testfixturerna med tredjepartsverktyg (inte keepass-craten som testas):
#   keepassxc-cli (KeePassXC) skapar v1.kdbx och kf.kdbx som KDBX 3.1 (AES-KDF); efter
#   redigeringen sparar KeePassXC v2.kdbx som KDBX 4. argon2.kdbx (KDBX 4, Argon2) skapas av
#   pykeepass, se make-kdbx4.py.
# Körs från repo-roten:
#   MSYS_NO_PATHCONV=1 docker run --rm -v "$PWD/crates/remotish-sync/tests:/t" alpine:3.20 sh /t/docker/make-kdbx.sh
set -e
apk add --no-cache keepassxc >/dev/null
OUT=/t/fixtures
PW='Remotish-KP-4!'
cd /tmp
rm -f v1.kdbx v2.kdbx kf.kdbx kf.keyx

cli() { keepassxc-cli "$@"; }
# add <db> <sökväg> <användare> <lösenord> [url] [anteckning]
add() {
  db=$1; path=$2; user=$3; pass=$4; url=${5:-}; notes=${6:-}
  printf '%s\n%s\n' "$PW" "$pass" | cli add -q -u "$user" ${url:+--url "$url"} ${notes:+--notes "$notes"} -p "$db" "$path"
}

printf '%s\n%s\n' "$PW" "$PW" | cli db-create -q -p v1.kdbx
for g in Servrar Servrar/Linux Nätverk Gammalt; do printf '%s\n' "$PW" | cli mkdir -q v1.kdbx "$g"; done
add v1.kdbx "Domänadmin" 'REMOTISH\Administrator' 'Sup3r!hemligt-åäö' 'rdp://dc1.remotish.test' 'Domänens administratör'
add v1.kdbx "Servrar/Webbserver" www webb-pw-1 'https://web.remotish.test'
add v1.kdbx "Servrar/Linux/Rootkonto" root root-pw-1
add v1.kdbx "Nätverk/Switchar" netadmin sw-pw-1
add v1.kdbx "Gammalt/Utgått" old old-pw

# v2: samma databas efter ändringar (lösenord + titel ändrad, en post borttagen, en ny).
cp v1.kdbx v2.kdbx
printf '%s\n%s\n' "$PW" webb-pw-2 | cli edit -q -p -t "Webbserver 01" v2.kdbx "Servrar/Webbserver"
printf '%s\n' "$PW" | cli rm -q v2.kdbx "Gammalt/Utgått"
add v2.kdbx "Nätverk/Brandvägg" fw fw-pw

# Databas som låses upp med lösenord + nyckelfil.
printf '%s\n%s\n' "$PW" "$PW" | cli db-create -q -p --set-key-file kf.keyx kf.kdbx
printf '%s\n%s\n' "$PW" kf-pw | cli add -q -k kf.keyx -u keyuser -p kf.kdbx "Nyckelpost"

cli db-info -q kf.kdbx -k kf.keyx <<EOF2 || true
$PW
EOF2
cp v1.kdbx v2.kdbx kf.kdbx kf.keyx "$OUT/"

ls -l "$OUT"
