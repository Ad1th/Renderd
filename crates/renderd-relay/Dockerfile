# renderd-relay: the Renderd rendezvous server and relay.
#
# Build from the repository root:
#   docker build -f crates/renderd-relay/Dockerfile -t renderd-relay .
# Run (see docs/RELAY.md):
#   docker run -d --name renderd-relay --restart unless-stopped \
#     --network host \
#     -v renderd-relay-state:/var/lib/renderd-relay \
#     renderd-relay --relay-public-addr <PUBLIC_IP>:7301

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# The repository's toolchain file asks for desktop targets this image
# does not need; build with the image's own stable toolchain instead.
RUN rm -f rust-toolchain.toml \
 && cargo build --release --locked -p renderd-relay \
 && mkdir -p /out/state \
 && cp target/release/renderd-relay /out/renderd-relay

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/renderd-relay /usr/local/bin/renderd-relay
COPY --from=build --chown=nonroot:nonroot /out/state /var/lib/renderd-relay
ENV RENDERD_RELAY_STATE_DIR=/var/lib/renderd-relay
USER nonroot
EXPOSE 7300/udp 7301/udp
VOLUME ["/var/lib/renderd-relay"]
ENTRYPOINT ["/usr/local/bin/renderd-relay"]
