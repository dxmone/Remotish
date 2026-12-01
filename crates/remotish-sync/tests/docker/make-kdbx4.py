# Skapar argon2.kdbx (KDBX 4, Argon2-KDF) med pykeepass, en tredjepartsimplementation.
# Körs från repo-roten:
#   MSYS_NO_PATHCONV=1 docker run --rm -v "$PWD/crates/remotish-sync/tests:/t" python:3.12-slim \
#     sh -c "pip install -q pykeepass && python /t/docker/make-kdbx4.py"
from pykeepass import create_database

kp = create_database("/t/fixtures/argon2.kdbx", password="Remotish-KP-Argon2!")
kunder = kp.add_group(kp.root_group, "Kunder")
kp.add_entry(kunder, "Kundportal", "kund", "argon2-pw", url="https://kund.example", notes="KDBX 4 / Argon2")
kp.save()
print(kp.version, kp.kdf_algorithm, kp.encryption_algorithm)
