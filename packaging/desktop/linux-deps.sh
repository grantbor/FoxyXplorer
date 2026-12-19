#!/usr/bin/env bash
set -euo pipefail
sudo apt-get update
sudo apt-get install -y pkg-config libxkbcommon-dev libwayland-dev libgl1-mesa-dev \
    libfontconfig1-dev libx11-dev libxcb1-dev libdbus-1-dev desktop-file-utils
