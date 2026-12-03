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
# Why3 starts provers with a core limit of 0, which a piped core_pattern (WSL) ignores: each
# cvc5 that runs out of memory then leaves a dump of up to ~780 MB. A limit of 1 stops the dump;
# raising it from 0 needs `--cap-add SYS_RESOURCE`. Without it cvc5 runs as before.
RUN mv /usr/bin/cvc5 /usr/bin/cvc5.real \
 && printf '#!/bin/sh\nprlimit --pid $$ --core=1:1 2>/dev/null\nexec /usr/bin/cvc5.real "$@"\n' > /usr/bin/cvc5 \
 && chmod +x /usr/bin/cvc5
WORKDIR /work
ENTRYPOINT ["why3"]
