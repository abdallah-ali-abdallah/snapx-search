#!/bin/bash
# Build the pinned private decision engine for every supported desktop target.
# Model downloads remain owned by Snapx, separately from application packaging.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
case $(uname -s) in
  Darwin) exec bash "$root/scripts/package/macos/build-decision-runtime.sh" ;;
  Linux) ;;
  *) echo "Unsupported decision-engine build target: $(uname -s)" >&2; exit 2 ;;
esac

revision=8642541b255bfb5dc39cd351a178be09013a55d6
source=${SNAPX_DECISION_LLAMA_SOURCE:-$root/Vendor/llama-decision.cpp}
build=$root/Vendor/llama-decision-build-linux
prefix=${SNAPX_DECISION_PREFIX:-$root/Vendor/decision-linux/runtime}
if [[ ! -d $source ]]; then
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch b11960 \
    https://github.com/ggml-org/llama.cpp.git "$source"
fi
[[ $(git -C "$source" rev-parse HEAD) == "$revision" ]] || {
  echo "Snapx requires the pinned decision engine b11960 ($revision)." >&2; exit 1;
}
vulkan=OFF
if command -v pkg-config >/dev/null && pkg-config --exists vulkan && command -v glslc >/dev/null; then
  vulkan=ON
fi
stamp="$revision $(uname -m) vulkan=$vulkan"
if [[ ! -x $build/bin/llama-server || $(cat "$build/snapx-build" 2>/dev/null) != "$stamp" ]]; then
  cmake -S "$source" -B "$build" -DCMAKE_BUILD_TYPE=Release \
    -DBUILD_SHARED_LIBS=OFF -DGGML_BACKEND_DL=OFF -DGGML_NATIVE=OFF \
    -DGGML_VULKAN="$vulkan" -DGGML_BLAS=OFF -DGGML_OPENMP=OFF \
    -DLLAMA_BUILD_SERVER=ON -DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF \
    -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_OPENSSL=OFF
  cmake --build "$build" --config Release --target llama-server --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
  printf '%s\n' "$stamp" > "$build/snapx-build"
fi
mkdir -p "$prefix/bin"
install -m 0755 "$build/bin/llama-server" "$prefix/bin/llama-server"
install -m 0644 "$source/LICENSE" "$prefix/LICENSE"
