FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
# Verify adds the executable, runtime assets and licences to /opt/app.
WORKDIR /opt/app
RUN install -d -o 65532 -g 65532 /config
VOLUME ["/config"]
# Serve HTTP on port 80. Terminate TLS at a reverse proxy.
ENV OXDALL_BIND=0.0.0.0:80
EXPOSE 80 443
USER 65532:65532
ENTRYPOINT ["/opt/app/oxdall"]
CMD ["serve"]
