# Boot the scoped profile with or without an invalid initial deletion file.
let
  trial = cold: import ./harness.nix { inherit cold; dual = false; rndis = true; firewall = "scoped"; };
in {
  healthy = trial "healthy";
  fault = trial "fault";
}
