{ dual, rndis ? false, inputOnly ? false, firewall ? null, cold ? null, parallelLogin ? false }:
assert !parallelLogin || (firewall == "trusted" && cold == null);
assert cold == null || (firewall == "scoped" && builtins.elem cold [ "healthy" "fault" ]);
assert firewall == null || (rndis && !inputOnly && builtins.elem firewall [ "scoped" "trusted" ]);
assert !inputOnly || rndis;
assert !(dual && rndis);
let
  compat = firewall != null;
  trusted = firewall == "trusted";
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
  # Cold boot installs the kit before the driver can run sha256sum -c.
  # Resolve the same pinned source for that kit, rule generation and all trials.
  usbInput = ../../usb_input.py;
  inputHash = builtins.hashFile "sha256" usbInput;
  # The guest imports exactly one fixed listener, including in ssh-action's isolated interpreter.
  listenerFiles = if parallelLogin then [
    ./parallel/ssh_listener.py ./parallel/connection.py ./parallel/usb_unit.py
    ./parallel/unit_trial.py ./parallel/pty_trial.py ./parallel/parallel_trial.py
  ] else [ ./ssh_listener.py ];
  pins = builtins.readFile ./pins + builtins.readFile
    (if parallelLogin then ./parallel/listener.pins else ./listener.pins);
  inputPins = builtins.filter (pkgs.lib.hasSuffix "  usb_input.py") (pkgs.lib.splitString "\n" pins);
  # Read the actual guest controls, not copies in this test directory.
  files = listenerFiles ++ [
    ./guest.py usbInput ./input_policy.py ./input_trial.py ./network.py ./reverse.py ./reverse-action
    ./forward-action ./forward_gate.py ./forward_trial.py ./forward-lease ../guest-forward
    ./ssh-action ./lease_readback.py ./ssh_gate.py ./ssh_trial.py ../guest-ssh
    ../guest-dual ./dual_trial.py ./owner-hooks ./dual-records
    ../../dispatch.sh ../guest-owner ../guest-network ../guest-reverse ../guest-service.py ../../local_service.py
  ] ++ (if rndis then [ ./rndis/usb_link.py ./rndis/dummy_gadget.py ./rndis/trial.py ] else [ ./veth/usb_link.py ])
    ++ pkgs.lib.optionals compat [ ./rndis/bind.py ./rndis/firewall_trial.py ];
  trial =
    if parallelLogin then "trial.py trusted parallel"
    else if compat then "trial.py ${firewall}"
    else if inputOnly then "trial.py input-only"
    else if rndis then "trial.py"
    else if dual then "reverse.py dual"
    else "reverse.py";
in
assert inputPins == [ "${inputHash}  usb_input.py" ];
pkgs.testers.runNixOSTest {
  name = "usb-reverse";
  nodes.phone = { lib, pkgs, ... }: {
    imports = lib.optional compat (import ./compat.nix { inherit usbInput; automatic = cold != null; });
    virtualisation = {
      memorySize = 768;
      cores = 1;
      vlans = lib.mkForce [];
      qemu.networkingOptions = lib.mkForce [ "-nic none" ];
    };
    boot.kernelParams = [ "scratch_usb_net=1" ] ++ lib.optional (cold == "fault") "scratch_fw_fault=1";
    boot.kernel.sysctl = {
      "net.ipv4.ip_forward" = 1;
      "net.ipv6.conf.all.forwarding" = 1;
    };
    networking = {
      useDHCP = false;
      useNetworkd = true;
    } // (if compat then {
      nftables.enable = true;
      nftables.flushRuleset = false;
      firewall = {
        enable = true;
        trustedInterfaces = lib.optional trusted "usb0";
        interfaces.vpn = { allowedTCPPorts = [ 22 18083 ]; allowedUDPPorts = [ 67 18083 ]; };
        interfaces.uplink = { allowedTCPPorts = [ 18083 ]; allowedUDPPorts = [ 67 18083 ]; };
        extraInputRules = lib.optionalString (!trusted) ''
          iifname "usb0" meta nfproto ipv4 udp dport 67 accept
          iifname "usb0" tcp dport 22 accept
        '';
      };
    } else { firewall.enable = false; });
    systemd.network.networks."10-usb" = {
      matchConfig.Name = "usb0";
      address = [ "172.16.42.1/24" "fd42::1/64" ];
      networkConfig = {
        DHCPServer = true;
        ConfigureWithoutCarrier = true;
        IPv6AcceptRA = false;
        LinkLocalAddressing = "no";
        IPv6DuplicateAddressDetection = 0;
      };
      dhcpServerConfig = { PoolOffset = 10; PoolSize = 20; EmitDNS = false; EmitRouter = false; };
      linkConfig.RequiredForOnline = "no";
    };
    systemd.network.wait-online.enable = false;
    services.openssh = {
      enable = true;
      openFirewall = trusted;
      settings = { PermitRootLogin = "prohibit-password"; PasswordAuthentication = false;
        KbdInteractiveAuthentication = false; AllowTcpForwarding = false; };
      extraConfig = "AuthenticationMethods publickey\nPerSourcePenalties no";
    };
    environment.systemPackages = [ pkgs.nftables pkgs.iproute2 pkgs.python3 pkgs.openssh ];
    environment.etc."usb-test-dhcp".source = pkgs.writeShellScript "lease" ''
      if [ "$1" = bound ] || [ "$1" = renew ]; then
        printf '%s|%s|%s\n' "$ip" "$router" "$dns" > /run/lease
      fi
    '';
    environment.etc."busybox".source = "${pkgs.pkgsStatic.busybox}/bin/busybox";
  };
  testScript = if cold != null then
    "profile = ${builtins.toJSON cold}\ninput_hash = ${builtins.toJSON inputHash}\n" + builtins.readFile ./cold.py
  else ''
    phone.start()
    phone.wait_for_unit("systemd-networkd.service")
    phone.wait_for_unit("sshd.service")
    import base64
    phone.succeed('mkdir -m 755 /etc/usb-test')
    ${builtins.concatStringsSep "\n" (map (file: ''
    payload = base64.b64encode(${builtins.toJSON (builtins.readFile file)}.encode()).decode()
    phone.succeed(f"echo {payload} | base64 -d > /etc/usb-test/${builtins.baseNameOf file}")
    '') files)}
    phone.succeed("cd /etc/usb-test; printf %s " + base64.b64encode(${builtins.toJSON pins}.encode()).decode() + " | base64 -d | sha256sum -c -")
    phone.succeed('chmod 755 /etc/usb-test/forward-action /etc/usb-test/forward-lease /etc/usb-test/reverse-action /etc/usb-test/ssh-action')
    status, report = phone.execute("rc=0; timeout 220 systemd-run --wait --collect --unit=observe --setenv=PATH=$PATH --property=RuntimeMaxSec=210s --property=StandardOutput=file:/run/observe.log --property=StandardError=inherit /run/current-system/sw/bin/python3 -u /etc/usb-test/${trial} || rc=$?; cat /run/observe.log; exit $rc", timeout=230)
    print(report, flush=True)
    assert status == 0, status
    phone.copy_from_machine("/run/cases.json")
  '';
}
