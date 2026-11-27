# syntax=docker/dockerfile:1@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183
# DarqlineMP crash report receiver, built from the launcher workspace (context: launcher/).
#
#   docker build -f reports/Dockerfile -t darqlinemp-reports .
#   docker run -d -v darqlinemp-reports:/srv/reports darqlinemp-reports
#
# Reports are kept in /srv/reports; settings: DARQLINEMP_REPORTS_* (see src/main.rs).

FROM rust:1-trixie@sha256:e84068000361bf3d4a5ba2b7647f62893528b1eb9f847d7a23b493f5ce8ea254 AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p darqlinemp-reports \
    && cp target/release/darqlinemp-reports /usr/local/bin/darqlinemp-reports

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN useradd --system --home-dir /srv/reports --shell /usr/sbin/nologin darqlinemp \
    && mkdir -p /srv/reports \
    && chown darqlinemp:darqlinemp /srv/reports
COPY --from=build /usr/local/bin/darqlinemp-reports /opt/darqlinemp/reports
USER darqlinemp
WORKDIR /srv/reports
EXPOSE 8080/tcp
ENTRYPOINT ["/opt/darqlinemp/reports"]
