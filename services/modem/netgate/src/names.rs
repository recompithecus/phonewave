pub const BUS_NAME: &str = "org.netgate";
pub const PATH: &str = "/org/netgate";
pub const CONFIGURE_ACTION: &str = "org.netgate.configure";
pub const STATE_DIR: &str = "/var/lib/netgate";
// zbus requires a literal in its attribute.
macro_rules! policy_interface {
    ($item:item) => {
        #[zbus::interface(name = "org.netgate.Policy1")]
        $item
    };
}
