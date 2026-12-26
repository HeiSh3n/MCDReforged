# The image of the Rust port of MCDR. It is built from the sources, at the root of the repository:
#
#     docker build -f docker/Dockerfile -t mcdreforged .
#
# MCDR is linked with the python of the base image, so the two stages have to use the same one

ARG BASE_IMAGE_TAG=3.13

FROM python:${BASE_IMAGE_TAG} AS build

RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
WORKDIR /src
COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY src src
COPY resources resources
COPY tests tests
RUN . "$HOME/.cargo/env" && cargo build --release --locked --bin mcdreforged

FROM python:${BASE_IMAGE_TAG}

ARG PYPI_INDEX=https://pypi.org/simple

COPY --from=build /src/target/release/mcdreforged /usr/local/bin/mcdreforged

# The python packages that upstream depends on: plugins may use them without naming them in their requirements
RUN <<EOT
set -eux
export PIP_ROOT_USER_ACTION=ignore
pip3 install -i "$PYPI_INDEX" --extra-index-url https://pypi.org/simple \
  "colorama>=0.4.4" "colorlog>=6.4" "packaging>=23.0" "parse>=1.18.0" pathspec "prompt-toolkit~=3.0" "psutil>=5.8.0" \
  "pydantic>=2.11" "requests>=2.26" resolvelib "ruamel.yaml~=0.17" "typing-extensions>=4.6.0" wcwidth
pip3 freeze
pip3 cache purge && rm -rf ~/.cache/
EOT

RUN <<EOT
set -eux
mkdir -p "$(python3 -m site --user-site)"
cat <<EOF > /etc/pip.conf
[global]
user = true
EOF
cat <<EOF >> ~/.bashrc

# Add Python user bin to PATH
export PATH="\$PATH:$(python3 -m site --user-base)/bin"
EOF
EOT

WORKDIR /mcdr
CMD ["mcdreforged", "start", "--auto-init"]
