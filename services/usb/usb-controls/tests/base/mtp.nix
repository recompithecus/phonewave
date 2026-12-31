# Same libmtp clients and checked responder as the original guest.
let tools = import ../guest.nix;
in map (builtins.elemAt tools) [ 9 10 ]
