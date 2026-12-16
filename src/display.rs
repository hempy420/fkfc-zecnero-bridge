//! FKFC: the summary and the per-rig table, as styled lines that the screen
//! draws in colour and the log prints plain.

use std::time::{Duration, SystemTime};

use crate::live::Settings;
use crate::stats::{network_hashes_per_block, Snapshot, BLOCK_SECONDS, QUIET_AFTER};

/// How a piece of text is shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Style {
    /// Plain.
    Normal,
    /// Headings.
    Bold,
    /// Good news: synced, blocks accepted.
    Good,
    /// Needs a look: backup node, quiet rig.
    Warn,
    /// A problem: node down, invalid shares, refused block.
    Bad,
    /// Offline rigs, secondary text.
    Dim,
}

/// One line of styled pieces.
pub type Line = Vec<(Style, String)>;

/// A line as plain text.
pub fn plain(line: &Line) -> String {
    line.iter().map(|(_, text)| text.as_str()).collect()
}

/// `7h28m41s`, `3m05s`, `12s`.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    let (days, h, m, sec) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    if days > 0 {
        format!("{days}d{h}h{m:02}m")
    } else if h > 0 {
        format!("{h}h{m:02}m{sec:02}s")
    } else if m > 0 {
        format!("{m}m{sec:02}s")
    } else {
        format!("{sec}s")
    }
}

/// A hashrate with its unit.
pub fn hashrate(h: f64) -> String {
    let (value, unit) = scale(h);
    format!("{value:.2} {unit}H/s")
}

fn scale(h: f64) -> (f64, &'static str) {
    if h >= 1e9 {
        (h / 1e9, "G")
    } else if h >= 1e6 {
        (h / 1e6, "M")
    } else if h >= 1e3 {
        (h / 1e3, "k")
    } else {
        (h, "")
    }
}

/// A difficulty, short: `120k`, `3.4M`.
pub fn short(n: f64) -> String {
    if n >= 1e9 {
        format!("{:.1}G", n / 1e9)
    } else if n >= 1e6 {
        format!("{:.1}M", n / 1e6)
    } else if n >= 1e4 {
        format!("{:.0}k", n / 1e3)
    } else if n >= 1e3 {
        format!("{:.1}k", n / 1e3)
    } else {
        format!("{n:.0}")
    }
}

fn ago(at: SystemTime) -> String {
    duration(SystemTime::now().duration_since(at).unwrap_or_default())
}

/// The summary lines.
pub fn summary(snap: &Snapshot, settings: &Settings, dev_fee: f64, version: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let online = snap.rigs.iter().filter(|r| r.online.is_some()).count();
    let rate_1h = snap.hashrate[1];
    let net = snap.network.hashrate;
    let share = if net > 0.0 { rate_1h * 100.0 / net } else { 0.0 };

    lines.push(vec![
        (Style::Bold, format!("fkfc-zecnero-bridge {version}")),
        (
            Style::Normal,
            format!(
                " | up {} | height {} | {online} rig{} online | {} over 1 h | {share:.2}% of the network",
                duration(snap.uptime),
                snap.network.height,
                if online == 1 { "" } else { "s" },
                hashrate(rate_1h),
            ),
        ),
    ]);
    lines.push(Vec::new());

    let node = &snap.node;
    let mut node_line = vec![(Style::Bold, "Node      ".to_string()), (Style::Normal, node.url.clone())];
    node_line.push(if node.main {
        (Style::Normal, " main".to_string())
    } else {
        (Style::Warn, " BACKUP".to_string())
    });
    node_line.push(if node.synced {
        (Style::Good, ", synced".to_string())
    } else {
        (Style::Bad, ", NOT READY".to_string())
    });
    if let Some(peers) = node.peers {
        node_line.push((Style::Normal, format!(", {peers} peers")));
    }
    if let Some(ms) = node.latency_ms {
        node_line.push((Style::Normal, format!(", {ms} ms")));
    }
    if node.nodes.len() > 1 {
        node_line.push((
            if node.others_down > 0 { Style::Warn } else { Style::Normal },
            format!(
                " | other nodes: {} ready, {} down or not synced",
                node.others_ready, node.others_down
            ),
        ));
    }
    lines.push(node_line);

    let algo = if snap.network.algorithm.is_empty() {
        String::new()
    } else {
        format!(" | {}", snap.network.algorithm)
    };
    lines.push(vec![
        (Style::Bold, "Network   ".to_string()),
        (
            Style::Normal,
            format!(
                "{} | difficulty {} | a block about every {}{algo}",
                hashrate(net),
                short(snap.network.difficulty),
                duration(Duration::from_secs_f64(BLOCK_SECONDS)),
            ),
        ),
    ]);

    let per_block = network_hashes_per_block(&snap.network);
    let found = snap.blocks.accepted + snap.blocks.refused + snap.blocks.other;
    let expected = if rate_1h > 0.0 && per_block > 0.0 {
        let secs = per_block / rate_1h;
        format!(
            "a block about every {} at the 1 h rate, about {:.1} a day",
            duration(Duration::from_secs_f64(secs.min(1e9))),
            86_400.0 / secs
        )
    } else {
        "no estimate yet".to_string()
    };
    lines.push(vec![
        (Style::Bold, "Expected  ".to_string()),
        (
            Style::Normal,
            format!(
                "{expected} | {:.2} expected since the start, {found} found",
                snap.blocks.expected
            ),
        ),
    ]);

    let mut blocks = vec![
        (Style::Bold, "Blocks    ".to_string()),
        (
            if snap.blocks.accepted > 0 { Style::Good } else { Style::Normal },
            format!("found {}", snap.blocks.accepted),
        ),
        (
            if snap.blocks.refused > 0 { Style::Bad } else { Style::Normal },
            format!(" | refused by the node {}", snap.blocks.refused),
        ),
    ];
    if let Some((at, rig, height)) = &snap.blocks.last {
        blocks.push((
            Style::Normal,
            format!(" | last one {} ago by {rig} (height {height})", ago(*at)),
        ));
    }
    lines.push(blocks);

    let mode = if settings.solo_difficulty {
        "solo difficulty (shares are blocks)".to_string()
    } else if let Some(d) = settings.share_difficulty {
        format!("fixed share difficulty {}", short(d as f64))
    } else if settings.var_diff {
        format!(
            "auto-tune, about {} shares a minute per connection",
            settings.shares_per_minute
        )
    } else {
        format!("fixed share difficulty {}", short(settings.start_share_difficulty as f64))
    };
    let fee = if dev_fee > 0.0 {
        format!(" | dev fee {dev_fee:.2}%")
    } else {
        " | dev fee off".to_string()
    };
    lines.push(vec![(Style::Bold, "Mode      ".to_string()), (Style::Normal, format!("{mode}{fee}"))]);

    lines
}

/// A table column.
struct Column {
    title: &'static str,
    width: usize,
    left: bool,
    /// Lower = dropped first in a narrow window.
    keep: u8,
}

const COLUMNS: [Column; 13] = [
    Column { title: "Rig", width: 16, left: true, keep: 9 },
    Column { title: "Miner", width: 20, left: true, keep: 2 },
    Column { title: "Diff", width: 7, left: false, keep: 7 },
    Column { title: "10m", width: 10, left: false, keep: 9 },
    Column { title: "1h", width: 10, left: false, keep: 8 },
    Column { title: "24h", width: 10, left: false, keep: 3 },
    Column { title: "Accepted", width: 9, left: false, keep: 8 },
    Column { title: "Stale", width: 6, left: false, keep: 5 },
    Column { title: "Stale%", width: 6, left: false, keep: 1 },
    Column { title: "Invalid", width: 7, left: false, keep: 6 },
    Column { title: "Blocks", width: 6, left: false, keep: 7 },
    Column { title: "Last share", width: 11, left: false, keep: 4 },
    Column { title: "Online", width: 10, left: false, keep: 0 },
];

/// The per-rig table, fitted to `width` characters.
pub fn table(snap: &Snapshot, width: usize) -> Vec<Line> {
    // Unit for the hashrate columns: the one that suits the biggest rig.
    let biggest = snap.rigs.iter().map(|r| r.hashrate[1]).fold(snap.hashrate[1], f64::max);
    let (_, unit) = scale(biggest.max(1.0));
    let divisor = match unit {
        "G" => 1e9,
        "M" => 1e6,
        "k" => 1e3,
        _ => 1.0,
    };

    // Drop the least useful columns until the table fits.
    let mut shown: Vec<usize> = (0..COLUMNS.len()).collect();
    let total = |shown: &[usize]| shown.iter().map(|&i| COLUMNS[i].width + 1).sum::<usize>();
    while total(&shown) > width.max(40) && shown.len() > 4 {
        let (pos, _) = shown
            .iter()
            .enumerate()
            .min_by_key(|(_, &i)| COLUMNS[i].keep)
            .expect("columns");
        shown.remove(pos);
    }

    let cell = |i: usize, text: &str| {
        let c = &COLUMNS[i];
        let text: String = text.chars().take(c.width).collect();
        if c.left {
            format!("{text:<w$} ", w = c.width)
        } else {
            format!("{text:>w$} ", w = c.width)
        }
    };

    let mut lines = Vec::new();
    let heading: String = shown
        .iter()
        .map(|&i| {
            let title = match COLUMNS[i].title {
                "10m" => format!("{unit}H/s 10m"),
                other => other.to_string(),
            };
            cell(i, &title)
        })
        .collect();
    lines.push(vec![(Style::Bold, heading.trim_end().to_string())]);

    let row_cells = |name: &str,
                     agent: &str,
                     diff: String,
                     rates: [f64; 3],
                     counts: (u64, u64, u64, u64),
                     stale_pct: f64,
                     last: String,
                     online: String| {
        let (accepted, stale, invalid, blocks) = counts;
        let values = [
            name.to_string(),
            agent.to_string(),
            diff,
            format!("{:.2}", rates[0] / divisor),
            format!("{:.2}", rates[1] / divisor),
            format!("{:.2}", rates[2] / divisor),
            accepted.to_string(),
            stale.to_string(),
            format!("{stale_pct:.1}%"),
            invalid.to_string(),
            blocks.to_string(),
            last,
            online,
        ];
        shown.iter().map(|&i| cell(i, &values[i])).collect::<String>()
    };

    for rig in &snap.rigs {
        let quiet = rig.online.is_some() && rig.last_share.is_none_or(|d| d > QUIET_AFTER);
        let bad = rig.invalid_percent() > 1.0;
        let name = if rig.connections > 1 {
            format!("{} (x{})", rig.name, rig.connections)
        } else {
            rig.name.clone()
        };
        let text = row_cells(
            &name,
            &rig.agent,
            short(rig.difficulty as f64),
            rig.hashrate,
            (rig.accepted, rig.stale, rig.invalid, rig.blocks),
            rig.stale_percent(),
            rig.last_share.map(duration).unwrap_or_else(|| "-".into()),
            rig.online.map(duration).unwrap_or_else(|| "offline".into()),
        );
        let style = if rig.online.is_none() {
            Style::Dim
        } else if bad {
            Style::Bad
        } else if quiet {
            Style::Warn
        } else if rig.blocks > 0 {
            Style::Good
        } else {
            Style::Normal
        };
        let mark = if rig.online.is_some() && (bad || quiet) { " !" } else { "" };
        lines.push(vec![(style, format!("{}{mark}", text.trim_end()))]);
    }

    let all = snap.accepted + snap.stale + snap.invalid;
    let stale_pct = if all == 0 { 0.0 } else { snap.stale as f64 * 100.0 / all as f64 };
    let blocks = snap.rigs.iter().map(|r| r.blocks).sum();
    let total_row = row_cells(
        "All",
        "",
        String::new(),
        snap.hashrate,
        (snap.accepted, snap.stale, snap.invalid, blocks),
        stale_pct,
        String::new(),
        String::new(),
    );
    lines.push(vec![(Style::Bold, total_row.trim_end().to_string())]);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::live::Live;
    use crate::stats::{ShareOutcome, Stats};
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn durations_read_like_the_mercabridge_screen() {
        assert_eq!(duration(Duration::from_secs(5)), "5s");
        assert_eq!(duration(Duration::from_secs(185)), "3m05s");
        assert_eq!(duration(Duration::from_secs(26_921)), "7h28m41s");
        assert_eq!(duration(Duration::from_secs(90_000)), "1d1h00m");
    }

    #[test]
    fn units_scale() {
        assert_eq!(hashrate(69_887_720.0), "69.89 MH/s");
        assert_eq!(hashrate(15_500.0), "15.50 kH/s");
        assert_eq!(short(632_274.0), "632k");
        assert_eq!(short(3_400_000.0), "3.4M");
    }

    #[test]
    fn the_table_has_a_row_per_rig_and_a_total_and_fits_narrow_windows() {
        let stats = Stats::new();
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        stats.connect("cpu-01", "XMRig/6.22.2", ip, 100_000);
        stats.connect("cpu-02", "SRBMiner-MULTI/3.9.5", ip, 100_000);
        stats.share("cpu-01", 100_000, ShareOutcome::Accepted);
        let snap = stats.snapshot(false, false);

        let wide = table(&snap, 200);
        assert_eq!(wide.len(), 4);
        assert!(plain(&wide[0]).contains("Last share"));
        assert!(plain(&wide[3]).starts_with("All"));

        let narrow = table(&snap, 60);
        assert!(plain(&narrow[0]).len() <= 80);
        assert!(!plain(&narrow[0]).contains("Online"));

        let live = Live::new(&Config::default(), None, false);
        let lines = summary(&snap, &live.get(), 0.5, "0.1.0");
        assert!(plain(&lines[0]).contains("2 rigs online"));
        assert!(plain(lines.last().unwrap()).contains("auto-tune"));
        assert!(plain(lines.last().unwrap()).contains("dev fee 0.50%"));
    }
}
