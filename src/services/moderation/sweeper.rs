use std::time::Duration;

use chrono::Utc;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use super::Moderation;

const SWEEP_INTERVAL: Duration = Duration::from_secs(15);

/// Kicks members who did not answer the captcha in time, until the shutdown.
pub async fn run(moderation: &Moderation, shutdown: CancellationToken) {
    let mut interval = tokio::time::interval(SWEEP_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = interval.tick() => {}
        }
        // Outside of `select!`, so a shutdown never interrupts a kick half way.
        if let Err(err) = moderation.sweep(Utc::now(), &shutdown).await {
            log::error!("captcha sweep failed: {err}");
        }
    }
    log::info!("captcha sweeper stopped");
}
