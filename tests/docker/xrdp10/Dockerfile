# Testserver för RDP med dynamisk storleksändring (Display Control, MS-RDPEDISP):
# xrdp 0.10 med xorgxrdp (Xorg-session) och XFCE från Debian trixie (desktop-base ger
# skrivbordsbakgrunden, så att bilden inte är nästan svart).
# Användare och lösenord: remotish / Remotish!Xrdp10 (bara för lokala tester).
FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        xrdp xorgxrdp xserver-xorg-core dbus dbus-x11 ssl-cert ca-certificates \
        xfce4-session xfwm4 xfce4-panel xfdesktop4 xfce4-settings xfconf xfce4-terminal \
        desktop-base x11-xserver-utils x11-utils xclip xdotool procps \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash remotish && echo 'remotish:Remotish!Xrdp10' | chpasswd \
    && echo 'startxfce4' > /home/remotish/.xsession && chown remotish:remotish /home/remotish/.xsession \
    && adduser xrdp ssl-cert
COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh
EXPOSE 3389
CMD ["/entrypoint.sh"]
