{ pkgs, lib, ... }:
let
  preflight = pkgs.writeShellScript "check-generated-firewall" ''
    set -eu
    # Inspect the real generated ExecStart, not a separately rendered table.
    rules=$(${pkgs.systemd}/bin/systemctl show -p ExecStart --value nftables.service | ${pkgs.gnused}/bin/sed -nE 's|.*path=(/nix/store/[a-z0-9]+-nftables-rules) ;.*|\1|p')
    test -x "$rules"
    # Same touch as the generated ensureDeletions. Never truncate previous data.
    ${pkgs.coreutils}/bin/touch /var/lib/nftables/deletions.nft
    echo "CHECK $rules" >>/run/fw-events
    ${pkgs.nftables}/bin/nft --check --file "$rules" >>/run/fw-events 2>&1
    echo "PASS $rules" >>/run/fw-events
  '';
in {
  systemd.services.nftables.serviceConfig = {
    ExecStartPre = [ preflight ];
    ExecReload = lib.mkBefore [ preflight ];
  };
  systemd.services.usb-boundary = {
    wantedBy = [ "sysinit.target" ];
    after = [ "local-fs.target" ];
    before = [ "sysinit.target" "nftables.service" ];
    unitConfig.DefaultDependencies = false;
    serviceConfig = { Type = "oneshot"; RemainAfterExit = true; };
    script = ''
      set -eu
      ${pkgs.nftables}/bin/nft -c -f ${./boundary.nft}
      ${pkgs.nftables}/bin/nft -f ${./boundary.nft}
      echo BOUNDARY >>/run/fw-events
    '';
  };
  systemd.services.usb-bind = {
    after = [ "usb-boundary.service" "nftables.service" "sys-kernel-config.mount" ];
    requires = [ "usb-boundary.service" "nftables.service" "sys-kernel-config.mount" ];
    serviceConfig = {
      Type = "oneshot"; RemainAfterExit = true;
      ExecStart = "/run/current-system/sw/bin/python3 -BS /etc/usb-test/bind.py";
      Environment = "PATH=/run/current-system/sw/bin";
    };
  };
}
