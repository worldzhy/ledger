# Bootstrap toolchain image for ledger.
#
# This image carries the toolchain needed to start a task plus the data
# libraries every task would otherwise install first. Project-specific
# dependencies are still installed per project during the assembly stage
# (ADR-003).

FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
ENV LANG=C.UTF-8
ENV LC_ALL=C.UTF-8
ENV PYTHONUNBUFFERED=1
ENV PIP_DISABLE_PIP_VERSION_CHECK=1

RUN apt-get update \
    && apt-get -o Acquire::Retries=5 -o Acquire::http::Timeout=60 install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        curl \
        git \
        jq \
        pkg-config \
        python3 \
        python3-dev \
        python3-pip \
        python3-venv \
        tar \
        unzip \
        zip \
    && rm -rf /var/lib/apt/lists/*

# Chinese fonts are required for chart and report output. Prefer Noto CJK and
# fall back to the smaller WenQuanYi font when the mirror drops the large
# package, so the image still renders Chinese text. Kept in its own layer so a
# font download failure does not discard the toolchain layer above.
RUN apt-get update \
    && ( apt-get -o Acquire::Retries=2 -o Acquire::http::Timeout=60 install -y --no-install-recommends fonts-noto-cjk \
         || apt-get -o Acquire::Retries=5 -o Acquire::http::Timeout=60 install -y --no-install-recommends fonts-wqy-microhei ) \
    && rm -rf /var/lib/apt/lists/*

# Baseline data libraries, preinstalled so offline runs can use them without
# reaching a package index. Ubuntu marks the system interpreter as externally
# managed, so the install is explicit about it.
# duckdb is pinned to match the DuckDB ENGINE version backing the host `duckdb`
# crate (=1.20001.0 -> engine v2.0.1) so agent-generated SQL behaves identically
# in tests and inside the transform container (ADR-033). Note the crate version
# and the engine version are different numbering schemes: the PyPI package
# version tracks the engine, not the crate.
RUN python3 -m pip install --no-cache-dir --break-system-packages \
        --retries 5 --timeout 60 \
        charset-normalizer==3.4.0 \
        pandas==2.2.3 \
        openpyxl==3.1.5 \
        pyarrow==17.0.0 \
        pdfplumber==0.11.4 \
        duckdb==2.0.1

# Container entry point for DAG transform nodes (ADR-033). The host invokes
# `python3 /usr/local/bin/ledger-transform-runner.py`; it reads
# /work/manifest.json and runs one agent-generated SQL or Python transform
# inside the sandbox.
COPY transform_runner.py /usr/local/bin/ledger-transform-runner.py
RUN chmod +x /usr/local/bin/ledger-transform-runner.py

RUN curl -LsSf https://astral.sh/uv/install.sh | env UV_INSTALL_DIR=/usr/local/bin sh

WORKDIR /workspace
