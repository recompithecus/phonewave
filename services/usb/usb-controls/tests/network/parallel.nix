# Same-account USB and VPN login lifecycle. Separate from the trusted firewall test.
import ./harness.nix {
  dual = false;
  rndis = true;
  firewall = "trusted";
  parallelLogin = true;
}
