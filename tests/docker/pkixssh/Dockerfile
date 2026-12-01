# PKIX-SSH (Roumen Petrov, https://roumenpetrov.info/secsh/) – OpenSSH med X.509-certifikat (RFC 6187
# och x509v3-sign-rsa) – byggd från källkod, för testerna av X.509-inloggning.
# Testet skapar CA, användarcertifikat och betrodd CA-fil och
# laddar om sshd (SIGHUP); se crates/remotish-session/tests/x509_pkixssh.rs.
FROM debian:stable-slim
ARG PKIXSSH=20.1
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      build-essential libssl-dev zlib1g-dev curl ca-certificates openssl xz-utils procps \
 && curl -fsSL -o /tmp/pkixssh.tar.gz https://roumenpetrov.info/secsh/src/pkixssh-${PKIXSSH}.tar.gz \
 && mkdir /src && tar -xzf /tmp/pkixssh.tar.gz -C /src --strip-components=1 \
 && cd /src && ./configure --prefix=/opt/pkixssh --sysconfdir=/etc/pkixssh --with-privsep-path=/var/empty --with-privsep-user=sshd >/dev/null \
 && make -j4 >/dev/null && make install >/dev/null \
 && rm -rf /var/lib/apt/lists/* /tmp/pkixssh.tar.gz
RUN useradd -r -d /var/empty -s /usr/sbin/nologin sshd 2>/dev/null; mkdir -p /var/empty \
 && useradd -m -s /bin/bash x509user && echo "x509user:$(head -c 24 /dev/urandom | base64)" | chpasswd \
 && mkdir -p /home/x509user/.ssh /etc/pkixssh/ca && chown -R x509user /home/x509user/.ssh \
 && touch /etc/pkixssh/ca/ca-bundle.crt \
 && printf 'Port 2222\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication yes\nCACertificateFile /etc/pkixssh/ca/ca-bundle.crt\nCACertificatePath /etc/pkixssh/ca/crt\nLogLevel DEBUG2\nPidFile /run/sshd.pid\n' > /etc/pkixssh/sshd_config.d.conf \
 && cat /etc/pkixssh/sshd_config.d.conf >> /etc/pkixssh/sshd_config
EXPOSE 2222
CMD ["/opt/pkixssh/sbin/sshd", "-D", "-e", "-f", "/etc/pkixssh/sshd_config"]
