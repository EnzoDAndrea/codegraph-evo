# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
# sourced in the Rust build stages. Native build (target = build platform): plain cargo and
# strip. arm64 or amd64 from the other one: GNU cross toolchain for rustc, cc/cxx (tree-sitter grammars), bindgen and
# strip. Exports CARGO_TARGET_ARGS, CARGO_OUT_DIR (path under target/) and STRIP.
if [ "${TARGETARCH:-}" = "${BUILDARCH:-}" ] || [ -z "${TARGETARCH:-}" ]; then
  CARGO_TARGET_ARGS=""; CARGO_OUT_DIR="."; STRIP=strip
elif [ "$TARGETARCH" = arm64 ]; then
  CARGO_TARGET_ARGS="--target aarch64-unknown-linux-gnu"; CARGO_OUT_DIR="aarch64-unknown-linux-gnu"
  STRIP=aarch64-linux-gnu-strip
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
  export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
  export AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar
  export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_gnu="--sysroot=/usr/aarch64-linux-gnu"
  export PKG_CONFIG_ALLOW_CROSS=1
elif [ "$TARGETARCH" = amd64 ]; then
  CARGO_TARGET_ARGS="--target x86_64-unknown-linux-gnu"; CARGO_OUT_DIR="x86_64-unknown-linux-gnu"
  STRIP=x86_64-linux-gnu-strip
  export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
  export CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++
  export AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar
  export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu="--sysroot=/usr/x86_64-linux-gnu"
  export PKG_CONFIG_ALLOW_CROSS=1
else
  echo "unsupported target $TARGETARCH" >&2; return 1
fi
export CARGO_TARGET_ARGS CARGO_OUT_DIR STRIP
