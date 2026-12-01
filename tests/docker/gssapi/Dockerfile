# GSSAPI/Kerberos-testserver:
# OpenSSH på 2222 med bara GSSAPI (gssapi-with-mic och GSSAPIKeyExchange/gssapi-keyex, RFC 4462) mot Samba-KDC:n i
# containern remotish-ad-rocket (realm ROCKETAD.LOCALHOST). Keytaben för host/sshkrb.localhost exporteras
# ur Samba (`samba-tool domain exportkeytab`) och KDC:ns adress sätts med `set-kdc` av provision.ps1;
# socat vidarebefordrar port 88 hit så att klienten på Windows når KDC:n på 127.0.0.1.
# Kerberos-användaren krbuser@ROCKETAD.LOCALHOST loggar in som det lokala kontot krbuser. Delegerade
# biljetter sparas i sessionen och tas inte bort efteråt (GSSAPICleanupCredentials no), så att klist visar dem.
# PerSourcePenalties no: testerna med fel lösenord ska inte stänga ute 127.0.0.1 för de andra testerna.
FROM debian:stable-slim
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openssh-server krb5-user socat \
 && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash krbuser \
 && mkdir -p /run/sshd \
 && printf 'Port 2222\nGSSAPIAuthentication yes\nGSSAPICleanupCredentials no\nGSSAPIKeyExchange yes\nGSSAPIStrictAcceptorCheck no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication no\nPermitRootLogin no\nUsePAM yes\nLogLevel DEBUG\nPerSourcePenalties no\n' > /etc/ssh/sshd_config.d/gssapi.conf
COPY set-kdc /usr/local/bin/set-kdc
RUN sed -i 's/\r$//' /usr/local/bin/set-kdc && chmod +x /usr/local/bin/set-kdc
EXPOSE 2222 88
CMD ["/usr/sbin/sshd", "-D", "-E", "/var/log/sshd.log"]
