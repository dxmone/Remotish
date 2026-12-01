# Testservrar för engångskod (keyboard-interactive) och Telnet/TLS:
#  - OpenSSH på 2222 med keyboard-interactive genom PAM: först lösenordet, sedan en engångskod
#    (pam_oath, TOTP) för användaren "otp" – för inloggningsdialogen per fråga (OTP).
#    sshd loggar på DEBUG-nivå i /var/log/sshd.log (testet av SSH-break, RFC 4335, läser den).
#  - Telnet/TLS ("Telnet/SSL") på 992: riktig telnetd (inetutils) bakom socat med ett självsignerat
#    certifikat (CN=localhost), och vanlig Telnet på 23.
# Engångskodens hemlighet och "senast använd" återställs med `reset-otp` (testerna gör det före
# inloggningen, så att en kod inte räknas som återanvänd mellan körningar).
FROM debian:stable-slim
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      openssh-server libpam-oath inetutils-telnetd inetutils-inetd socat openssl \
 && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash otp && echo 'otp:Remotish!Otp2026' | chpasswd \
 && useradd -m -s /bin/bash remotish && echo 'remotish:Remotish!Tls2026' | chpasswd \
 && mkdir -p /run/sshd \
 && printf '#!/bin/sh\nprintf "HOTP/T30/6 otp - 3132333435363738393031323334353637383930\\n" > /etc/users.oath\nchmod 600 /etc/users.oath\n' > /usr/local/bin/reset-otp \
 && chmod +x /usr/local/bin/reset-otp && /usr/local/bin/reset-otp \
 && sed -i 's/^@include common-auth/@include common-auth\nauth required pam_oath.so usersfile=\/etc\/users.oath window=4 digits=6/' /etc/pam.d/sshd \
 && printf 'Port 2222\nUsePAM yes\nKbdInteractiveAuthentication yes\nPasswordAuthentication no\nPubkeyAuthentication no\nAuthenticationMethods keyboard-interactive\nPermitRootLogin no\nLogLevel DEBUG\n' > /etc/ssh/sshd_config.d/otp.conf \
 && openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj '/CN=localhost' -addext 'basicConstraints=critical,CA:FALSE' -addext 'subjectAltName=DNS:localhost' -keyout /etc/ssl/private/telnet.key -out /etc/ssl/certs/telnet.crt \
 && cat /etc/ssl/private/telnet.key /etc/ssl/certs/telnet.crt > /etc/ssl/private/telnet.pem \
 && echo 'telnet stream tcp nowait root /usr/sbin/telnetd telnetd' > /etc/inetd.conf
EXPOSE 2222 992 23
CMD ["sh", "-c", "/usr/sbin/sshd -E /var/log/sshd.log && /usr/sbin/inetutils-inetd && exec socat OPENSSL-LISTEN:992,fork,reuseaddr,cert=/etc/ssl/private/telnet.pem,verify=0 TCP:127.0.0.1:23"]
