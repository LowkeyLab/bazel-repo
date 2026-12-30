{ pkgs, inputs, ... }:

let
  aspectSrc = inputs.aspect-cli-src;
in
pkgs.rustPackages_1_100.rustPlatform.buildRustPackage (
  finalAttrs:
  let
    patchedCrate = crate: version: pkgs.applyPatches {
      name = "${crate}-${version}-patched";
      src = "${finalAttrs.cargoDeps}/${crate}-${version}";
      # The vendor entry is a store symlink; unpack a writable copy to patch.
      unpackCmd = ''
        cp -RL --no-preserve=mode "$curSrc" ${crate}-${version}
      '';
      patches = [ "${aspectSrc}/patches/${crate}+${version}.patch" ];
    };
  in
  {
    pname = "aspect";
    version = "unstable-${inputs.aspect-cli-src.shortRev or "unknown"}";

    src = aspectSrc;

    # Avoid linking the full dependency graph into each test with fat LTO.
    env.CARGO_PROFILE_RELEASE_LTO = "off";

    cargoLock = {
      lockFile = "${aspectSrc}/Cargo.lock";
      allowBuiltinFetchGit = true;
    };

    postPatch = ''
      # Upstream's Cargo path override expects the copy normally prepared by
      # cargo patch-crate. Stage the source already patched by Nix.
      mkdir -p target/patch
      cp -RL --no-preserve=mode "${patchedCrate "starlark" "0.14.2"}" target/patch/starlark-0.14.2
      cp -RL --no-preserve=mode "${patchedCrate "starlark_derive" "0.14.2"}" target/patch/starlark_derive-0.14.2
      cp -RL --no-preserve=mode "${patchedCrate "wiggle-macro" "34.0.2"}" target/patch/wiggle-macro-34.0.2
      cp -RL --no-preserve=mode "${patchedCrate "witx" "0.9.1"}" target/patch/witx-0.9.1

      # The integration-test daemon stand-in must exist in the Nix sandbox.
      substituteInPlace crates/aspect-cli/tests/exec_log_event.rs \
        crates/aspect-cli/tests/gitlab_lint_patch.rs \
        crates/aspect-cli/tests/no_change_set.rs \
        --replace-fail '"/bin/sleep"' '"${pkgs.coreutils}/bin/sleep"'

      substituteInPlace crates/aspect-cli/tests/tui_runtime.rs \
        --replace-fail '"/usr/bin/env"' '"${pkgs.coreutils}/bin/env"'
    '';

    cargoBuildFlags = [
      "--package"
      "aspect-cli"
      "--bin"
      "aspect-cli"
    ];

    nativeBuildInputs = [
      pkgs.pkg-config
      pkgs.protobuf
    ];

    buildInputs = [
      pkgs.openssl
      # zstd-sys probes libzstd with pkg-config --static.
      (pkgs.zstd.override { enableStatic = true; })
    ];

    nativeCheckInputs = [
      pkgs.git
      pkgs.perl
      # The terminal integration tests inspect stopped children with ps.
      pkgs.procps
    ];

    preCheck = ''
      # The fixture's fallback builds basil without Nix's profile and target.
      cargo build --offline --release --target ${pkgs.stdenv.hostPlatform.rust.rustcTarget} -p basil
      export BASIL_BIN="$PWD/target/${pkgs.stdenv.hostPlatform.rust.rustcTarget}/release/basil"

      # CLI integration tests extract builtins into a writable cache.
      export ASPECT_CLI_CACHE="$TMPDIR/aspect-cli-cache"
      # exec_log_event filters ASPECT_* but preserves the XDG cache setting.
      export XDG_CACHE_HOME="$TMPDIR/cache"
    '';

    postInstall = ''
      mv "$out/bin/aspect-cli" "$out/bin/aspect"
    '';

    meta = with pkgs.lib; {
      description = "Aspect CLI";
      homepage = "https://github.com/aspect-build/aspect-cli";
      license = licenses.asl20;
      platforms = [ "x86_64-linux" ];
      sourceProvenance = with sourceTypes; [ fromSource ];
      mainProgram = "aspect";
    };
  }
)
