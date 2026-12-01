# Testserver för RDP med NLA (CredSSP/NTLM): FreeRDP:s shadow-server på en Xvfb-skärm.
# Användare och lösenord: remotish / Remotish!Nla1 (bara för lokala tester).
FROM debian:bookworm-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        freerdp2-shadow-x11 winpr-utils xvfb x11-apps ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN winpr-hash -u remotish -p 'Remotish!Nla1' -f sam > /etc/rdp-sam
EXPOSE 3389
# Skärmen får innehåll (xeyes, xclock) så att det syns att bilden kommer fram.
CMD Xvfb :0 -screen 0 1280x800x24 & sleep 1; DISPLAY=:0 xeyes -geometry 600x400+100+100 & DISPLAY=:0 xclock -geometry 300x300+800+200 & \
    DISPLAY=:0 exec freerdp-shadow-cli /port:3389 /sec:nla +auth /sam-file:/etc/rdp-sam
