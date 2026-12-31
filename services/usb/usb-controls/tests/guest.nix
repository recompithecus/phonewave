let
  # Standalone test dependencies only. No device flake or system configuration.
  pin = {
    lastModified = 1790185690;
    narHash = "sha256-xJ+X4hBtOcAFGBOe5nAMyMUeF9foJBmIOu3NjBqBycU=";
    owner = "NixOS";
    repo = "nixpkgs";
    rev = "4975466d324710c576dc11ad614684e6bd8cad8e";
    type = "github";
  };
  pkgs = import (builtins.fetchTree pin) { system = "x86_64-linux"; };
in
with pkgs; [ linux.out linux.modules qemu_kvm pkgsStatic.busybox xz cpio python3 systemd glibc libmtp.bin (callPackage ../adapters/transfer-responder.nix { withTests = true; }) libgphoto2 python3Packages.pillow ]
