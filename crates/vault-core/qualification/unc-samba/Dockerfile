FROM debian:bookworm
RUN apt-get update && apt-get install -y --no-install-recommends samba \
    && rm -rf /var/lib/apt/lists/*
COPY smb.conf /etc/samba/smb.conf
COPY start.sh /opt/start-samba.sh
ENTRYPOINT ["sh", "/opt/start-samba.sh"]
