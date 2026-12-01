# SSH1 (protokoll 1.5) för testerna av SSH1-klienten:
# Debian 8 "jessie" (arkivet, debian/eol) med OpenSSH 6.7p1, som fortfarande har SSH1 ("Protocol 1").
# Bara för test: SSH1 är osäkert. Användaren "ssh1" loggar in med lösenord eller RSA-nyckel
# (~/.ssh/authorized_keys i SSH1-format "bitar e n"; testet lägger dit sin nyckel).
FROM debian/eol:jessie
RUN apt-get update -o Acquire::Check-Valid-Until=false \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --force-yes --no-install-recommends openssh-server \
 && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash ssh1 && echo 'ssh1:Remotish!Ssh1' | chpasswd \
 && mkdir -p /var/run/sshd /home/ssh1/.ssh && chown ssh1 /home/ssh1/.ssh && chmod 700 /home/ssh1/.ssh \
 && ssh-keygen -t rsa1 -N '' -f /etc/ssh/ssh_host_key >/dev/null \
 && printf 'Port 2222\nProtocol 1\nHostKey /etc/ssh/ssh_host_key\nServerKeyBits 768\nRSAAuthentication yes\nPasswordAuthentication yes\nUsePrivilegeSeparation no\nLogLevel DEBUG\nUsePAM no\n' > /etc/ssh/sshd_config
EXPOSE 2222
CMD ["/usr/sbin/sshd", "-D", "-e"]
