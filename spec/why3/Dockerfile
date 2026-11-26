# Why3 with cvc5 and z3 provers, for the WhyML models in this directory.
# Verified image: why3 1.8.0, cvc5 1.1.2, z3 4.13.3 (the local log10-why3 image).
# Build: docker build -t log10-why3 spec/why3
# Run:   docker run --rm -v "C:/Users/mosim/AndroidStudioProjects/log10-Agent/spec/why3:/work" log10-why3 prove -P cvc5 -t 20 X.mlw
FROM debian:trixie-slim
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
 && apt-get install -y --no-install-recommends why3 cvc5 z3 \
 && rm -rf /var/lib/apt/lists/* \
 && why3 config detect || true
WORKDIR /work
ENTRYPOINT ["why3"]
