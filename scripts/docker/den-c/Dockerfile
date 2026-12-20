FROM archlinux:latest

RUN pacman -Syu --noconfirm --needed \
    openssh \
    neovim \
    curl \
    tar \
    gzip \
    util-linux \
    inetutils \
    socat \
    iproute2 \
    procps-ng \
    sudo \
    && pacman -Sc --noconfirm

RUN useradd -m -G wheel -s /bin/bash panda \
    && echo 'panda ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/panda \
    && mkdir -p /home/panda/.ssh \
    && chmod 700 /home/panda/.ssh

COPY id_den_test /home/panda/.ssh/id_ed25519
COPY id_den_test.pub /home/panda/.ssh/id_ed25519.pub
COPY id_den_test.pub /home/panda/.ssh/authorized_keys
RUN chown -R panda:panda /home/panda/.ssh \
    && chmod 600 /home/panda/.ssh/id_ed25519 \
    && chmod 600 /home/panda/.ssh/authorized_keys

COPY den /usr/local/bin/den
COPY dend /usr/local/bin/dend
COPY zmx /usr/local/bin/zmx
RUN chmod 755 /usr/local/bin/den /usr/local/bin/dend /usr/local/bin/zmx

RUN ssh-keygen -A \
    && mkdir -p /run/sshd

ENV XDG_RUNTIME_DIR=/tmp/runtime
RUN mkdir -p /tmp/runtime && chown panda:panda /tmp/runtime && chmod 700 /tmp/runtime

EXPOSE 22

CMD ["/usr/sbin/sshd", "-D"]
