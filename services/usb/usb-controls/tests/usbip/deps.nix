# Select only the portable ramdisk dependencies, not the fixture or responders.
let tools = import ../guest.nix;
in map (builtins.elemAt tools) [ 0 1 2 3 4 5 6 8 ]
