{ automatic }:
{ pkgs, lib, ... }:
let
  boundary = pkgs.runCommandLocal "guest-usb-boundary.nft" { } ''
    cp ${../../usb_input.py} usb_input.py
    cp ${./input_policy.py} input_policy.py
    ${pkgs.python3}/bin/python3 -BS input_policy.py > "$out"
    cat ${./boundary.nft} >> "$out"
  '';
  dependencies = lib.optional automatic "usb-test-kit.service"
    ++ [ "usb-boundary.service" "nftables.service" "sys-kernel-config.mount" ];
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
  # Real files, not symlinks: the guest guards check their resolved paths.
  systemd.services.usb-test-kit = lib.mkIf automatic {
    after = [ "local-fs.target" ];
    unitConfig.DefaultDependencies = false;
    serviceConfig = { Type = "oneshot"; RemainAfterExit = true; };
    script = ''
      set -eu
      mkdir -m 755 /etc/usb-test
      ${lib.concatMapStringsSep "\n" (file: "install -m444 ${file} /etc/usb-test/${builtins.baseNameOf file}")
        [ ./guest.py ../../usb_input.py ./input_policy.py ./rndis/bind.py ./rndis/usb_link.py ./rndis/dummy_gadget.py ]}
      echo KIT >>/run/fw-events
    '';
  };
  systemd.services.nftables.serviceConfig = {
    ExecStartPre = lib.optional automatic (pkgs.writeShellScript "cold-boot-fixture" ''
      set -eu
      case " $(< /proc/cmdline) " in
        *' scratch_fw_fault=1 '*)
          test ! -e /var/lib/nftables/deletions.nft
          echo 'not valid guest firewall syntax' >/var/lib/nftables/deletions.nft
          echo FAULT >>/run/fw-events ;;
      esac
    '') ++ [ preflight ];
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
      ${pkgs.nftables}/bin/nft -c -f ${boundary}
      ${pkgs.nftables}/bin/nft -f ${boundary}
      echo BOUNDARY >>/run/fw-events
    '';
  };
  systemd.services.usb-bind = {
    # sysinit requests the bind, but must not wait for the later firewall.
    wantedBy = lib.optional automatic "sysinit.target";
    unitConfig.DefaultDependencies = lib.mkIf automatic false;
    before = lib.optional automatic "systemd-networkd.service";
    after = dependencies;
    requires = dependencies;
    serviceConfig = {
      Type = "oneshot"; RemainAfterExit = true;
      ExecStart = "/run/current-system/sw/bin/python3 -BS /etc/usb-test/bind.py";
      Environment = "PATH=/run/current-system/sw/bin";
    };
  };
}
