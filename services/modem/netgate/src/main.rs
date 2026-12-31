#[macro_use]
mod names;
mod bus;
mod clock;
mod daemon;
mod filter;
mod links;
mod policy;
mod polkit;
fn main() -> anyhow::Result<()> {
    async_io::block_on(async {
        let conn = zbus::Connection::system().await?;
        daemon::run(conn.clone(), conn).await
    })
}
