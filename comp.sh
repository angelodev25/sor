# Archivo para compilar el proyecto desde una VM mas potente que mi maquina
docker run --rm -v "$PWD":/src -w /src \
  -v sor-rustup-2204:/usr/local/rustup \
  -v sor-cargo-2204:/usr/local/cargo \
  -v sor-target-cache:/target \
  -v sor-apt-cache:/var/cache/apt \
  -v sor-apt-lib:/var/lib/apt \
  -e PATH=/usr/local/cargo/bin:/usr/bin:/bin \
  -e RUSTUP_HOME=/usr/local/rustup \
  -e CARGO_HOME=/usr/local/cargo \
  -e CARGO_TARGET_DIR=/target \
  ubuntu:22.04 bash -c "rm -f /etc/apt/apt.conf.d/docker-clean && apt-get update && apt-get install -y curl build-essential mold ffmpeg libasound2-dev pkg-config make libfontconfig1-dev libfreetype6-dev && (command -v rustup >/dev/null || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal) && cargo build --release -j\$(nproc) && mkdir -p /src/target/release && cp /target/release/sor /src/target/release/sor"