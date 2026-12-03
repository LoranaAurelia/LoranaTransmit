#[tokio::main(worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    hyp_stream::node::run(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "relay.toml".into())
            .into(),
        true,
    )
    .await
}
