FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
# Release verification appends COPY ${TARGETARCH}/ /opt/app/ for both architectures.
WORKDIR /opt/app
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates tzdata \
    && rm -rf /var/lib/apt/lists/*
ENV TZ=UTC
EXPOSE 80 443
VOLUME ["/config"]
HEALTHCHECK CMD ["/opt/app/oxdall", "--healthcheck"]
ENTRYPOINT ["/opt/app/oxdall"]
CMD ["serve", "--container"]
