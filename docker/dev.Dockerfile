# Build and test image. The base is pinned by digest, so a changed tag
# cannot slip in.
FROM rust:1.100-bookworm@sha256:75d26c23c24cc6ea1cdabf0714a6bff8fd7bf3248716043fd7ae86dac7f41b94

RUN rustup component add clippy rustfmt

# linux-perf shows where the time goes (./run profile); it needs the
# PERFMON capability, which only that command grants. Valgrind's callgrind
# counts the instructions run, exactly and the same each time (`./run
# count`): where a timing's noise is larger than a change's effect.
RUN apt-get update \
    && apt-get install -y --no-install-recommends linux-perf valgrind \
    && rm -rf /var/lib/apt/lists/*

# cargo-deny checks dependencies against the RustSec advisories, allowed
# sources and licences. A release binary pinned by version and SHA-256, so
# installing it compiles and runs no third-party code.
ARG DENY_VERSION=0.20.2
RUN set -eu; \
    case "$(uname -m)" in \
      aarch64) target=aarch64-unknown-linux-musl; sum=995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d ;; \
      x86_64) target=x86_64-unknown-linux-musl; sum=9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f ;; \
      *) echo "no cargo-deny for $(uname -m)"; exit 1 ;; \
    esac; \
    name=cargo-deny-$DENY_VERSION-$target; \
    curl -sSfL -o /tmp/deny.tar.gz \
      "https://github.com/EmbarkStudios/cargo-deny/releases/download/$DENY_VERSION/$name.tar.gz"; \
    echo "$sum  /tmp/deny.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/deny.tar.gz -C /tmp; \
    install -m 0755 "/tmp/$name/cargo-deny" /usr/local/cargo/bin/cargo-deny; \
    rm -rf /tmp/deny.tar.gz "/tmp/$name"

# The reference: C Lua 5.4.7, for differential tests only. It is a tool in
# this image, never a dependency of moonlet. Pinned by SHA-256.
ARG LUA_VERSION=5.4.7
ARG LUA_SHA256=9fbf5e28ef86c69858f6d3d34eccc32e911c1a28b4120ff3e84aaa70cfbf1e30
RUN set -eu; \
    curl -sSfL -o /tmp/lua.tar.gz "https://www.lua.org/ftp/lua-$LUA_VERSION.tar.gz"; \
    echo "$LUA_SHA256  /tmp/lua.tar.gz" | sha256sum -c -; \
    mkdir /tmp/lua && tar -xzf /tmp/lua.tar.gz -C /tmp/lua --strip-components=1; \
    make -C /tmp/lua linux >/dev/null; \
    install -m 0755 /tmp/lua/src/lua /usr/local/bin/lua5.4; \
    rm -rf /tmp/lua /tmp/lua.tar.gz

# The official Lua 5.4.7 test suite (MIT, notice in the archive), the judge
# of correctness. Only its .lua files are used; its C helpers are not built.
ARG TESTS_SHA256=8a4898ffe4c7613c8009327a0722db7a41ef861d526c77c5b46114e59ebf811e
RUN set -eu; \
    curl -sSfL -o /tmp/tests.tar.gz "https://www.lua.org/tests/lua-$LUA_VERSION-tests.tar.gz"; \
    echo "$TESTS_SHA256  /tmp/tests.tar.gz" | sha256sum -c -; \
    mkdir -p /opt/lua-tests && tar -xzf /tmp/tests.tar.gz -C /opt/lua-tests --strip-components=1; \
    rm /tmp/tests.tar.gz

WORKDIR /work
