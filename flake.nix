{
  description = "ai-harness TSecBench runtime environment (Nix, arm64-native)";

  inputs.nixpkgs.url = "https://github.com/NixOS/nixpkgs/archive/refs/heads/nixos-unstable.tar.gz";

  outputs = { self, nixpkgs }:
    let
      systems = [ "aarch64-linux" "x86_64-linux" ];
      perSystem = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in {
      packages = perSystem (pkgs:
        let
          pythonEnv = pkgs.python3.withPackages (ps: [
            ps.pwntools ps.pycryptodome ps.requests
          ]);
          ai-harness = pkgs.rustPlatform.buildRustPackage {
            pname = "ai-harness";
            version = "0.1.0";
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;
            cargoBuildFlags = [ "--bin" "ai-harness" ];
            doCheck = false;
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = [ pkgs.openssl pkgs.sqlite ];
            # Use buildRustPackage's default install hook: cargoBuildHook passes
            # --target @rustcTargetSpec@, so the binary is under
            # target/<triple>/release, not target/release.
          };
          tools = pkgs.buildEnv {
            name = "tsecbench-tools";
            paths = (with pkgs; [
              ghidra feroxbuster ffuf nmap sqlmap gobuster hydra samba binwalk
              p7zip gdb strace binutils tcpdump libpcap nodejs pnpm patchelf
              qemu-user ltrace checksec netcat-openbsd sqlite file unzip zip xz
              jq git curl wget less vim procps psmisc iproute2 bind openssl bash
              coreutils cacert
            ]) ++ [ pythonEnv ];
            pathsToLink = [ "/bin" "/share" "/lib" "/libexec" "/opt" "/etc" ];
            ignoreCollisions = true;
          };
          runtime = pkgs.buildEnv {
            name = "tsecbench-runtime";
            paths = [ tools ai-harness ];
            pathsToLink = [ "/bin" "/share" "/lib" "/libexec" "/opt" "/etc" ];
            ignoreCollisions = true;
          };
        in {
          default = runtime;
          inherit runtime tools ai-harness;
        });
    };
}
