#!/usr/bin/env bash
# Ubuntu 24.04. Only needed on the build machine.
set -euo pipefail
sudo apt-get update -qq
sudo apt-get install -y --no-install-recommends \
    g++-mingw-w64-x86-64-posix binutils-mingw-w64-x86-64 mingw-w64-x86-64-dev \
    nasm pkg-config ninja-build cmake make
