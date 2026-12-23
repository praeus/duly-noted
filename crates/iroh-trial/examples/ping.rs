//! `cargo run -p iroh-trial --example ping -- <endpoint id>`, or `-- serve` to
//! be the other side.

#[tokio::main]
async fn main() -> iroh_trial::Result<()> {
    tracing_subscriber::fmt::init();
    let arg = std::env::args()
        .nth(1)
        .ok_or("give an endpoint id, or `serve`")?;
    if arg == "serve" {
        let router = iroh_trial::serve().await?;
        println!("{}", router.endpoint().id());
        tokio::time::sleep(std::time::Duration::from_secs(600)).await;
        return Ok(());
    }
    let start = std::time::Instant::now();
    let echo = iroh_trial::ping(arg.parse()?, "hello from the desktop").await?;
    println!("echo in {:?}: {echo}", start.elapsed());
    Ok(())
}
