#!/bin/bash
# Produce the self-contained Metal-capable Decision server, separately from
# the no-logits llama.cpp libraries used by the embedding engine.
set -euo pipefail
cd "$(dirname "$0")/../../.."

tag=b11960
revision=8642541b255bfb5dc39cd351a178be09013a55d6
source=${SNAPX_DECISION_LLAMA_SOURCE:-$PWD/Vendor/llama-decision.cpp}
build=$PWD/Vendor/llama-decision-build-macos
prefix=${SNAPX_DECISION_PREFIX:-${SNAPX_DECISION_BUILD_DIR:-$PWD/Vendor/decision-macos}/runtime}
minimum=${MACOSX_DEPLOYMENT_TARGET:-13.0}
server=$build/bin/llama-server
stamp="$revision $minimum"
if [[ ! -d $source ]]; then
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$tag" \
    https://github.com/ggml-org/llama.cpp.git "$source"
fi
if [[ $(git -C "$source" rev-parse HEAD) != "$revision" ]]; then
  echo "The Snapx Decision runtime requires llama.cpp $tag ($revision)." >&2
  exit 1
fi

if [[ ! -x $server || $(cat "$build/snapx-build" 2>/dev/null) != "$stamp" ]]; then
  cmake -S "$source" -B "$build" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_OSX_DEPLOYMENT_TARGET="$minimum" -DCMAKE_OSX_ARCHITECTURES=arm64 \
  -DBUILD_SHARED_LIBS=OFF -DGGML_BACKEND_DL=OFF -DGGML_NATIVE=OFF \
  -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_BLAS=OFF \
  -DLLAMA_BUILD_SERVER=ON -DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF \
  -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_OPENSSL=OFF
  cmake --build "$build" --config Release --target llama-server --parallel 8
  [[ -x $server ]]
  printf '%s\n' "$stamp" > "$build/snapx-build"
fi
mkdir -p "$prefix/bin"
install -m 0755 "$server" "$prefix/bin/llama-server"
install -m 0644 "$source/LICENSE" "$prefix/LICENSE"
