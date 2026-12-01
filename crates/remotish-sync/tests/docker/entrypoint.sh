#!/bin/sh
# Provisionerar domänen vid första start och kör sedan samba i förgrunden.
set -e
REALM="${REALM:-REMOTISH.TEST}"
DOMAIN="${DOMAIN:-REMOTISH}"
ADMINPASS="${ADMINPASS:-Remotish!Test2026}"
if [ ! -f /var/lib/samba/private/sam.ldb ]; then
  rm -f /etc/samba/smb.conf
  # DOMAIN_SID (valfri) väljer domänens SID, t.ex. så att objectSid blir giltig UTF-8 (rocket_ad_sync_sql).
  samba-tool domain provision --realm="$REALM" --domain="$DOMAIN" --server-role=dc \
    --dns-backend=SAMBA_INTERNAL --adminpass="$ADMINPASS" ${DOMAIN_SID:+--domain-sid=$DOMAIN_SID}
  # Tillåt enkel bindning över okrypterad LDAP (bara för test!).
  sed -i '/^\[global\]/a\	ldap server require strong auth = no' /etc/samba/smb.conf
fi
exec samba -i --debug-stdout
