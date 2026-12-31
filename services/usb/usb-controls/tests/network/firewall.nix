# Run one profile at a time: nix build --impure -f firewall.nix scoped  (or trusted).
let
  trial = firewall: import ./harness.nix { inherit firewall; dual = false; rndis = true; };
in {
  scoped = trial "scoped";
  trusted = trial "trusted";
}
