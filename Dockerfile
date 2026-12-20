# Dedicated server image. Build in the repository root:  docker build -t mp-server .
# Run (data folder with MP_Data_<map>.json and MP_Map_<map>.lua):
#   docker run -d --name mp-server -p 47820:47820/tcp -p 47820:47820/udp \
#     -v /srv/mp-data:/data mp-server --map Berlin --name "My server"
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p mp-server

FROM debian:bookworm-slim
COPY --from=build /src/target/release/mp-server /usr/local/bin/mp-server
VOLUME /data
EXPOSE 47820/tcp 47820/udp
ENTRYPOINT ["mp-server", "--data-dir", "/data"]
