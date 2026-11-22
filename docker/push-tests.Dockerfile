FROM ghcr.io/astral-sh/uv:0.12.3@sha256:2d890623d310b57771ce840f0da5eed5fc6d657da05ffaa45d82797b53fa3abc AS uv
FROM docker.io/library/ubuntu@sha256:88a381d5b5eeb2b35d3ad70925a362c37ce569daf43ede89ff818ec20e4d3794

COPY --from=uv /uv /uvx /bin/
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates git libatomic1 libssl-dev nodejs \
    && rm -rf /var/lib/apt/lists/*
RUN uv python install 3.13 \
    && uv tool install --only-binary=:all: soldr \
    && git config --global --add safe.directory /repo

ENV BOSN_TEST_ISOLATED=1 \
    PATH=/root/.local/bin:$PATH \
    PYTHONDONTWRITEBYTECODE=1
WORKDIR /repo
