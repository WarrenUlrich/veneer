{ pkgs ? import <nixpkgs> {} }:

# What veneer's own tests need, on Linux: SpiderMonkey (mozjs-sys) built from source for the host.
# The games that use veneer build it for Windows in their own shells.
pkgs.mkShell {
  nativeBuildInputs = with pkgs; [
    # Rust comes from rustup (see shellHook): nixpkgs' wrappers would shadow its toolchain.
    rustup
    pkg-config
    python3
    rust-analyzer
    # `tsc` for the UI's own TypeScript (ui/src/ui.d.ts, ui.js).
    typescript
    llvmPackages.llvm
  ];

  # SpiderMonkey's build: bindgen's libclang, and gcc for the tools it runs.
  LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
  HOST_CC = "gcc";
  HOST_CXX = "g++";
  # Its Linux build turns gcc's -Wformat-security without -Wformat into an error.
  hardeningDisable = [ "format" ];

  shellHook = ''
    if ! rustup toolchain list 2>/dev/null | grep -q '^stable'; then
      rustup toolchain install stable --profile minimal --component rust-src,rustfmt,clippy
    fi

    # nixpkgs' rustup patches each toolchain's bundled lld to run through rustup's ld-wrapper.sh by
    # its store path, which goes when nixpkgs moves rustup: point it at this shell's.
    for wrapper in "''${RUSTUP_HOME:-$HOME/.rustup}"/toolchains/*/lib/rustlib/*/bin/gcc-ld/ld.lld; do
      [ -f "$wrapper" ] || continue
      if grep -q '/nix-support/ld-wrapper.sh' "$wrapper" \
        && ! grep -qF '"${pkgs.rustup}/nix-support/ld-wrapper.sh"' "$wrapper"; then
        sed -i -E 's|"/nix/store/[^"]*-rustup-[^"/]*/nix-support/ld-wrapper.sh"|"${pkgs.rustup}/nix-support/ld-wrapper.sh"|' "$wrapper"
      fi
    done

    if RUSTUP_CARGO="$(rustup which --toolchain stable cargo 2>/dev/null)"; then
      TOOLCHAIN_BIN="$(dirname "$RUSTUP_CARGO")"
      export PATH="$TOOLCHAIN_BIN:$HOME/.cargo/bin:$PATH"
      export RUSTC="$TOOLCHAIN_BIN/rustc"
    fi

    # bindgen's libclang knows none of gcc's headers; gcc's own intrinsics are left out.
    export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu="$(g++ -E -x c++ - -v < /dev/null 2>&1 \
      | sed -n '/#include <...> search starts here:/,/End of search list./p' | grep '^ ' | grep -v '/lib/gcc/' | sed 's/^ */-isystem /' | tr '\n' ' ')"
  '';
}
