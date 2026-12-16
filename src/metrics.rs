//! FKFC: a Prometheus text endpoint. Any request on the listen address gets
//! the current figures; there is nothing else to serve, so there is no router.

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::devfee::DevFee;
use crate::live::Live;
use crate::stats::Stats;

/// Escapes a label value.
fn label(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ")
}

/// The metrics text.
pub fn render(stats: &Stats, live: &Live, dev_fee: &DevFee) -> String {
    let settings = live.get();
    let snap = stats.snapshot(settings.rolling_stats, false);
    let mut out = String::new();

    let mut gauge = |name: &str, help: &str, value: f64| {
        let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}");
    };
    gauge("zmr_uptime_seconds", "Seconds since the bridge started.", snap.uptime.as_secs() as f64);
    gauge("zmr_height", "Height of the block being mined.", f64::from(snap.network.height));
    gauge("zmr_network_hashrate", "Network hashrate the node estimates, H/s.", snap.network.hashrate);
    gauge("zmr_network_difficulty", "Network difficulty.", snap.network.difficulty);
    gauge("zmr_hashrate_10m", "Bridge hashrate over 10 minutes, H/s.", snap.hashrate[0]);
    gauge("zmr_hashrate_1h", "Bridge hashrate over 1 hour, H/s.", snap.hashrate[1]);
    gauge("zmr_shares_accepted_total", "Accepted shares since start.", snap.accepted as f64);
    gauge("zmr_shares_stale_total", "Stale shares since start.", snap.stale as f64);
    gauge("zmr_shares_invalid_total", "Invalid shares since start.", snap.invalid as f64);
    gauge("zmr_blocks_accepted_total", "Blocks the node took.", snap.blocks.accepted as f64);
    gauge("zmr_blocks_refused_total", "Blocks the node refused.", snap.blocks.refused as f64);
    gauge("zmr_blocks_expected", "Blocks the shares since start were expected to find.", snap.blocks.expected);
    gauge("zmr_dev_fee_percent", "Developer fee, percent of the miner's block reward (0 = off).", dev_fee.percent());
    gauge("zmr_node_switches_total", "Times the bridge changed node.", snap.node.switches as f64);

    let _ = writeln!(out, "# HELP zmr_node_up Node answers.\n# TYPE zmr_node_up gauge");
    for (url, up, _, _) in &snap.node.nodes {
        let _ = writeln!(out, "zmr_node_up{{node=\"{}\"}} {}", label(url), u8::from(*up));
    }
    let _ = writeln!(out, "# HELP zmr_node_synced Node ready to serve work.\n# TYPE zmr_node_synced gauge");
    for (url, _, ready, _) in &snap.node.nodes {
        let _ = writeln!(out, "zmr_node_synced{{node=\"{}\"}} {}", label(url), u8::from(*ready));
    }
    let _ = writeln!(out, "# HELP zmr_node_active Node in use.\n# TYPE zmr_node_active gauge");
    for (url, _, _, active) in &snap.node.nodes {
        let _ = writeln!(out, "zmr_node_active{{node=\"{}\"}} {}", label(url), u8::from(*active));
    }

    type PerRig = (&'static str, &'static str, fn(&crate::stats::RigRow) -> f64);
    let per_rig: [PerRig; 7] = [
        ("zmr_worker_hashrate_10m", "Rig hashrate over 10 minutes, H/s.", |r| r.hashrate[0]),
        ("zmr_worker_hashrate_1h", "Rig hashrate over 1 hour, H/s.", |r| r.hashrate[1]),
        ("zmr_worker_difficulty", "Rig share difficulty.", |r| r.difficulty as f64),
        ("zmr_worker_accepted", "Rig accepted shares.", |r| r.accepted as f64),
        ("zmr_worker_stale", "Rig stale shares.", |r| r.stale as f64),
        ("zmr_worker_invalid", "Rig invalid shares.", |r| r.invalid as f64),
        ("zmr_worker_online", "Rig connected (1) or not (0).", |r| f64::from(u8::from(r.online.is_some()))),
    ];
    for (name, help, value) in per_rig {
        let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
        for rig in &snap.rigs {
            let ip = rig.ip.map(|ip| ip.to_string()).unwrap_or_default();
            let _ = writeln!(
                out,
                "{name}{{worker=\"{}\",ip=\"{}\"}} {}",
                label(&rig.name),
                label(&ip),
                value(rig)
            );
        }
    }

    out
}

/// Serves the metrics on `addr` until the bridge stops.
pub async fn serve(addr: SocketAddr, stats: Arc<Stats>, live: Arc<Live>, dev_fee: Arc<DevFee>) {
    let listener = match TcpListener::bind(addr).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::error!(%addr, %error, "could not serve metrics");
            return;
        }
    };
    tracing::info!("Serving metrics on http://{addr}/metrics");

    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        };
        let body = render(&stats, &live, &dev_fee);
        tokio::spawn(async move {
            let mut request = [0u8; 1024];
            let _ = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut request)).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = tokio::time::timeout(Duration::from_secs(5), stream.write_all(response.as_bytes())).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Network};
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn metrics_name_every_rig_with_its_address_in_order() {
        let stats = Stats::new();
        stats.connect("cpu-01", "XMRig", IpAddr::V4(Ipv4Addr::new(10, 0, 0, 218)), 1000);
        let live = Live::new(&Config::default(), None, false);
        let fee = DevFee::with_address(0.0, Network::Mainnet, "");
        let text = render(&stats, &live, &fee);
        assert!(text.contains("zmr_worker_online{worker=\"cpu-01\",ip=\"10.0.0.218\"} 1"));
        assert!(text.contains("zmr_dev_fee_percent 0"));
    }
}
