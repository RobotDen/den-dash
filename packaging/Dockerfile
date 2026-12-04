# Den Dash container image. It copies the prebuilt static binary for the target platform; nothing is
# compiled here, so the image builds for amd64 and arm64 without emulation. Build context: a directory
# holding dist/linux/<arch>/den-dash (the release workflow lays it out) and this packaging/ directory.
#
#   docker run -p 127.0.0.1:8080:8080 -v den-dash-data:/data ghcr.io/robotden/den-dash
#
# distroless static, nonroot (uid 65532): CA certificates and a user, no shell or package manager.
FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab

ARG TARGETARCH
LABEL org.opencontainers.image.title="Den Dash" \
      org.opencontainers.image.description="A self-hosted dashboard for the screens around a home or a home lab" \
      org.opencontainers.image.source="https://github.com/RobotDen/den-dash" \
      org.opencontainers.image.licenses="Apache-2.0"

COPY --chmod=0755 dist/linux/${TARGETARCH}/den-dash /usr/local/bin/den-dash
# /data must exist and belong to the nonroot user, so a fresh named volume is writable. The database
# goes in a subdirectory that Den Dash creates owner-only, so a bind-mounted directory that is
# root-owned or open to other users still works.
COPY --chown=65532:65532 packaging/container-data/ /data/

# In a container the port is only reachable where it is published: `-p 127.0.0.1:8080:8080` keeps it
# on this machine.
ENV DEN_DASH_LISTEN=0.0.0.0:8080 \
    DEN_DASH_DATA_DIR=/data/den-dash
EXPOSE 8080
VOLUME ["/data"]
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/den-dash"]
