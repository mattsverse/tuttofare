# The `tuttofare-desktop` image: a Linux desktop (Xfce on a virtual display) that people can watch
# and control from the agent's panel. Tuttofare builds it from these files on first use, tagged by
# their hash, so editing them makes new computers use a new image. Existing computers keep theirs.
FROM debian:trixie-slim

ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8 \
    DISPLAY=:0 \
    SCREEN_SIZE=1280x800x24

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        xvfb x11vnc socat x11-xserver-utils xdotool dbus-x11 \
        xfce4 xfce4-terminal adwaita-icon-theme fonts-dejavu-core \
        firefox-esr \
        bash ca-certificates curl git less nano procps python3 sudo unzip wget \
    && rm -rf /var/lib/apt/lists/*

COPY tuttofare-desktop tuttofare-screen /usr/local/bin/
RUN chmod 755 /usr/local/bin/tuttofare-desktop /usr/local/bin/tuttofare-screen

WORKDIR /root
CMD ["tuttofare-desktop"]
