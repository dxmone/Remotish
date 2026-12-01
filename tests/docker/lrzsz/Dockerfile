# Riktig lrzsz (sz/rz, sx/rx, sb/rb) för ZMODEM-, XMODEM- och YMODEM-tester och C-Kermit för
# Kermit-tester. Alpine saknar paketen, därför Debian.
FROM debian:stable-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends lrzsz ckermit && rm -rf /var/lib/apt/lists/*
CMD ["sleep", "infinity"]
