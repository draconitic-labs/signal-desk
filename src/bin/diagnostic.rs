//! Bounded live verification; only sanitized public market observations are emitted.
use signal_desk_core::{Config, Engine};
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(30)
        .clamp(1, 45);
    let engine = Engine::new(Config::load());
    let runner = tokio::spawn(engine.clone().run());
    tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
    let snapshot = engine.snapshot();
    engine.shutdown();
    let _ = runner.await;
    println!(
        "{}",
        serde_json::to_string(&snapshot).expect("public snapshot serialization")
    );
    if snapshot.market.is_none()
        || !snapshot.book.synced
        || snapshot.benchmark.value.is_none()
        || snapshot.diagnostics.subscription_errors != 0
    {
        std::process::exit(2);
    }
}
