//! `zecnero-bridge` serves Zecnero block templates to RandomX miners.
//!
//! It polls `zecnerod` for a block template, assembles the 140-byte
//! proof-of-work input of specification section 5.4.3, serves it to a miner as
//! a stratum job, and turns a winning nonce back into a block for
//! `submitblock`.
//!
//! The two interfaces are written down in `docs/plans/bridge-node-contract.md`
//! and `docs/plans/bridge-miner-contract.md`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::config::{Config, MiningConfig, Network, StratumConfig};
use crate::devfee::DevFee;
use crate::error::BridgeError;
use crate::live::Live;
use crate::logbuf::LogSink;
use crate::nodes::NodePool;
use crate::stats::Stats;
use crate::job::header::{self, HeaderPrefix, EXTRA_NONCE_LEN};
use crate::job::{share_target, JobStore, Work};
use crate::node::template::{self, BlockTemplate};
use crate::node::{NodeClient, NodeError, ProposalOutcome};
use crate::pow::Verifier;
use crate::stratum::messages::Algorithm;
use crate::stratum::Server;

pub mod config;
pub mod devfee;
pub mod display;
pub mod error;
pub mod job;
pub mod live;
pub mod logbuf;
pub mod metrics;
pub mod node;
pub mod nodes;
pub mod pow;
pub mod stats;
pub mod stratum;
pub mod tui;
pub mod vardiff;

/// The fork's version, shown on the screen.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How the binary runs the bridge (FKFC).
#[derive(Debug, Default)]
pub struct RunOptions {
    /// Where log lines go, for the screen and the stats table.
    pub logs: Option<LogSink>,
    /// Take over the terminal with the text interface.
    pub tui: bool,
    /// Whether standard output is a terminal (for `color = "auto"`).
    pub terminal: bool,
    /// The config file the settings screen writes.
    pub config_path: Option<std::path::PathBuf>,
    /// Turn on the FKFC features (stats, auto-tune, backup nodes, dev fee,
    /// metrics). Off, the bridge serves exactly as upstream zecnero-bridge.
    pub fkfc: bool,
}

#[cfg(test)]
mod tests;

/// Runs the bridge until it is interrupted, or until the listener or the
/// template task stops.
///
/// Only an interrupt is a success. Everything else is an error, so that a
/// process supervisor restarts a bridge that can no longer do its job. A node
/// that is starting, unreachable or still syncing is waited for, not an error.
pub async fn run(config: Config) -> Result<(), BridgeError> {
    run_with(config, RunOptions::default()).await
}

/// [`run`] with the FKFC screen, stats table and settings file.
pub async fn run_with(config: Config, options: RunOptions) -> Result<(), BridgeError> {
    // A bridge that cannot recompute a share's proof of work would have to take
    // the miner's word for it, so the RandomX library is checked first.
    let verifier = Verifier::start()?;
    let node = Arc::new(NodeClient::new(&config.node)?);

    let (keep_jobs, per_connection) = config.stratum.job_limits();

    if keep_jobs != config.stratum.keep_jobs {
        tracing::warn!(
            "keep_jobs = {} must be larger than max_connections = {}, with room for {per_connection} \
             jobs per connection: keeping {keep_jobs}. Set keep_jobs = {keep_jobs} or more in the \
             config file",
            config.stratum.keep_jobs,
            config.stratum.max_connections,
        );
    }

    let store = Arc::new(Mutex::new(
        JobStore::new(keep_jobs, per_connection).with_nonce_cap(config.stratum.max_nonces_per_job),
    ));
    let (work_tx, work_rx) = watch::channel(None);

    let listen_addr = config.stratum.listen_addr;
    let listener =
        TcpListener::bind(listen_addr)
            .await
            .map_err(|source| BridgeError::StratumBind {
                addr: listen_addr,
                source,
            })?;
    tracing::info!(
        "Listening for miners on {}",
        listener.local_addr().unwrap_or(listen_addr)
    );

    let network = tokio::select! {
        result = wait_for_network(&node, &config) => result?,
        result = tokio::signal::ctrl_c() => {
            result?;
            tracing::info!("interrupted, shutting down");
            return Ok(());
        }
    };

    let stats = Arc::new(Stats::new());
    let live = Arc::new(Live::new(&config, options.config_path.clone(), options.terminal));
    let pool = Arc::new(NodePool::new(node.clone(), &config.node, network)?);
    let dev_fee = Arc::new(DevFee::new(
        if options.fkfc { config.mining.dev_fee_percent } else { 0.0 },
        network,
    ));
    let block_dir = (!config.mining.block_dir.is_empty())
        .then(|| std::path::PathBuf::from(&config.mining.block_dir));

    if pool.len() > 1 {
        tracing::info!("{} backup node(s) configured", pool.len() - 1);
    }

    if options.fkfc {
        tokio::spawn(pool.clone().health_task(stats.clone()));

        if let Some(addr) = config.metrics.listen_addr {
            tokio::spawn(metrics::serve(addr, stats.clone(), live.clone(), dev_fee.clone()));
        }
    }

    let mut server = Server::new(
        store.clone(),
        work_rx,
        node.clone(),
        config.stratum.clone(),
        verifier.clone(),
    );
    if options.fkfc {
        server = server.with_fkfc(stratum::Fkfc {
            stats: stats.clone(),
            live: live.clone(),
            pool: pool.clone(),
            block_dir,
        });
    }
    let server = Arc::new(server);

    let templates = tokio::spawn(template_task(
        pool.clone(),
        network,
        config.mining.clone(),
        config.stratum.clone(),
        work_tx,
        store,
        verifier,
        dev_fee.clone(),
        stats.clone(),
    ));

    let (quit_tx, quit_rx) = tokio::sync::oneshot::channel::<()>();
    let logs = options.logs.clone().unwrap_or_default();

    if options.tui && options.fkfc {
        let context = tui::Context {
            stats: stats.clone(),
            live: live.clone(),
            logs: logs.clone(),
            dev_fee: dev_fee.clone(),
            version: VERSION,
        };
        std::thread::spawn(move || tui::run(context, quit_tx));
    } else {
        drop(quit_tx);
        if options.logs.is_some() && config.display.stats_interval_secs > 0 {
            tokio::spawn(print_stats(
                stats.clone(),
                live.clone(),
                dev_fee.clone(),
                logs.clone(),
                config.display.stats_interval_secs,
            ));
        }
    }

    let quit = async move {
        // A screen that is not there never sends: wait for good.
        if quit_rx.await.is_err() {
            std::future::pending::<()>().await;
        }
    };

    tokio::select! {
        result = stratum::serve(listener, server) => result?,
        () = quit => {
            tracing::info!("quit from the screen, shutting down");
        }
        name = stop_signal() => {
            tracing::info!("stopping on {name}");
        }
        result = templates => {
            if let Err(error) = result {
                tracing::error!(%error, "the template task panicked");
            }

            // A bridge without a template task serves the work it already has
            // and nothing else, which a supervisor started with
            // `Restart=on-failure` only notices if this is a failure.
            return Err(BridgeError::TemplateTaskStopped);
        }
    }

    Ok(())
}

/// Asks the node which network it is on, and checks it against
/// `node.network` if the configuration names one.
///
/// The network fixes the proof-of-work limit the bridge holds templates to,
/// so this is the first call the bridge makes.
pub async fn connect(
    node: &NodeClient,
    configured: Option<Network>,
) -> Result<Network, BridgeError> {
    let (network, info) = node.detect_network().await?;

    if let Some(configured) = configured {
        if configured != network {
            return Err(BridgeError::NetworkMismatch {
                configured,
                node: network,
            });
        }
    }

    tracing::info!(
        "Connected to zecnerod at {}: {network}, height {}",
        node.url(),
        info.blocks,
    );

    Ok(network)
}

/// Waits for the node to answer, and returns its network.
///
/// A node that is not running yet, or refuses the credentials, is asked again
/// every `retry_interval_secs`, saying why each time. A node on the wrong
/// network, or one the bridge does not understand, stops the bridge.
async fn wait_for_network(node: &NodeClient, config: &Config) -> Result<Network, BridgeError> {
    loop {
        match connect(node, config.node.network).await {
            Ok(network) => return Ok(network),
            Err(BridgeError::Node(NodeError::UnknownChain(chain))) => {
                return Err(NodeError::UnknownChain(chain).into())
            }
            Err(BridgeError::Node(error)) => log_node_not_ready(&error),
            Err(error) => return Err(error),
        }

        sleep_secs(config.mining.retry_interval_secs).await;
    }
}

/// Says, in one line, why the node has no work yet.
fn log_node_not_ready(error: &NodeError) {
    match error {
        NodeError::Unreachable { url, reason } => {
            tracing::warn!("Waiting for zecnerod at {url}: {reason}");
        }
        error => tracing::warn!("{error}"),
    }
}

/// Says how far the node has synced, in the line
/// `Waiting for node to sync: height X / Y (Z%)`, or that it has synced and
/// its mempool has not started yet.
async fn log_sync_progress(node: &NodeClient, error: &NodeError) {
    match node.blockchain_info().await {
        Ok(info) => tracing::info!(
            "{}",
            info.sync_state(error.is_mempool_inactive()).waiting_line()
        ),
        Err(error) => log_node_not_ready(&error),
    }
}

/// Fetches one template, assembles its block, and asks the node whether the
/// block is well formed.
///
/// Proposal mode does not check proof of work, so this tests the bridge's
/// header serialization against the node's without any mining. See
/// `docs/plans/bridge-node-contract.md` section 9.
///
/// A rejection is an error, so that the check can gate the work it is meant to
/// gate: the node's reason is logged and carried in
/// [`BridgeError::ProposalRejected`], and the binary exits non-zero. A node
/// that is still syncing is [`BridgeError::Syncing`], with its progress.
pub async fn check_template(config: &Config) -> Result<(), BridgeError> {
    let node = NodeClient::new(&config.node)?;
    let network = connect(&node, config.node.network).await?;

    let template = match node.block_template(None).await {
        Ok(template) => template,
        Err(error) if error.is_syncing() => {
            let status = match node.blockchain_info().await {
                Ok(info) => info.sync_state(error.is_mempool_inactive()).status(),
                Err(_) => format!("Node is still syncing ({error})"),
            };

            return Err(BridgeError::Syncing { status });
        }
        Err(error) => return Err(error.into()),
    };

    tracing::info!(
        %network,
        height = template.height,
        transactions = template.transactions.len(),
        previous_block = %template.previous_block_hash,
        "fetched a template",
    );

    let target = header::check_template(&template, network)?;
    tracing::info!(target = %format_args!("{target:#x}"), "the template agrees with itself");
    log_algorithm(&template, None);

    let prefix = HeaderPrefix::new(&template, [0u8; EXTRA_NONCE_LEN])?;
    let pow_input = *prefix.job_blob()?;
    let block = header::serialize_block(&pow_input, &template);

    tracing::info!(
        bytes = block.len(),
        block = %hex::encode(reversed(header::block_hash(&pow_input))),
        "assembled the block",
    );

    match node.propose_block(&hex::encode(&block)).await? {
        ProposalOutcome::Valid => {
            tracing::info!("the node accepted the proposal: the assembled block is well formed");
            check_dev_fee_block(&node, &template, config, network).await
        }
        ProposalOutcome::Rejected(reason) => {
            tracing::error!(%reason, "the node rejected the proposal");
            Err(BridgeError::ProposalRejected(reason))
        }
    }
}

/// FKFC: with the dev fee on, the same check for the block with the fee output.
async fn check_dev_fee_block(
    node: &NodeClient,
    template: &BlockTemplate,
    config: &Config,
    network: Network,
) -> Result<(), BridgeError> {
    let fee = DevFee::new(config.mining.dev_fee_percent, network);
    if !fee.active() {
        return Ok(());
    }
    let changed = match fee.apply(template) {
        Ok(changed) => changed,
        Err(error) => {
            return Err(BridgeError::ProposalRejected(format!("dev fee: {error}")));
        }
    };
    let prefix = HeaderPrefix::new(&changed, [0u8; EXTRA_NONCE_LEN])?;
    let block = header::serialize_block(prefix.job_blob()?, &changed);
    match node.propose_block(&hex::encode(&block)).await? {
        ProposalOutcome::Valid => {
            tracing::info!(
                fee = ?fee.script.as_ref().and_then(|s| devfee::fee_value(&changed, s)),
                "the node accepted the dev fee block too",
            );
            Ok(())
        }
        ProposalOutcome::Rejected(reason) => {
            tracing::error!(%reason, "the node rejected the dev fee block");
            Err(BridgeError::ProposalRejected(format!("dev fee block: {reason}")))
        }
    }
}

/// Keeps the current work up to date with the node.
///
/// A failure here is not fatal: the node may be starting, syncing, or without a
/// miner address, and the bridge waits it out rather than exiting under a
/// process supervisor.
#[allow(clippy::too_many_arguments)]
async fn template_task(
    pool: Arc<NodePool>,
    network: Network,
    mining: MiningConfig,
    stratum: StratumConfig,
    work_tx: watch::Sender<Option<Arc<Work>>>,
    store: Arc<Mutex<JobStore>>,
    verifier: Verifier,
    dev_fee: Arc<DevFee>,
    stats: Arc<Stats>,
) {
    let mut node_changed = pool.subscribe();
    let mut seeds: HashMap<u32, [u8; 32]> = HashMap::new();
    let mut prepared: Option<(Algorithm, [u8; 32])> = None;
    let mut long_poll_id: Option<String> = None;
    let mut previous_tip: Option<[u8; 32]> = None;
    let mut generation: u64 = 0;
    let mut algorithm: Option<Algorithm> = None;
    let mut waiting_for_sync = false;

    loop {
        let node = pool.active();
        let sent = long_poll_id.clone();
        let answer = tokio::select! {
            answer = node.block_template(sent.as_deref()) => Some(answer),
            _ = node_changed.changed() => None,
        };
        let Some(answer) = answer else {
            // Another node is in use now: start over there, without its long poll.
            long_poll_id = None;
            continue;
        };
        let template = match answer {
            Ok(template) => template,
            // The node holds a long poll until there is new work, so reaching the bridge's own
            // deadline is a quiet chain, not a failure.
            Err(NodeError::LongPollDeadline(seconds)) => {
                tracing::info!(seconds, "no new work from the node, asking again");
                continue;
            }
            Err(error) if error.is_syncing() => {
                waiting_for_sync = true;
                log_sync_progress(&node, &error).await;
                sleep_secs(mining.retry_interval_secs).await;
                continue;
            }
            Err(error) => {
                log_node_not_ready(&error);
                sleep_secs(mining.retry_interval_secs).await;
                continue;
            }
        };

        if std::mem::take(&mut waiting_for_sync) {
            tracing::info!("Node synced, serving work at height {}", template.height);
        }

        let repeated = mining.long_poll && sent.is_some() && sent == template.long_poll_id;

        long_poll_id = if mining.long_poll {
            template.long_poll_id.clone()
        } else {
            None
        };

        // A node that long polls holds the call open until the template is
        // stale. One that answers a long poll without a `longpollid` returns
        // at once, so the bridge has to pace itself or it spins on the node.
        let unpaced = mining.long_poll && long_poll_id.is_none();

        if unpaced {
            tracing::warn!(
                "the node's template has no longpollid, polling every {} seconds instead",
                mining.poll_interval_secs,
            );
        }

        let template = with_dev_fee(&node, template, &dev_fee).await;

        match build_work(
            &node,
            network,
            template,
            &mut seeds,
            &stratum,
            generation + 1,
        )
        .await
        {
            Ok(work) => {
                generation += 1;
                stats.set_work(work.template.height, work.algorithm.name());
                log_algorithm(&work.template, algorithm);
                algorithm = Some(work.algorithm);

                // The share check's machine is built as soon as the algorithm
                // or key changes, so the first share on new work does not wait
                // for a cache.
                if prepared != Some((work.algorithm, work.seed_hash)) {
                    verifier.prepare(work.algorithm, work.seed_hash);
                    prepared = Some((work.algorithm, work.seed_hash));
                }

                let tip = work.template.previous_block_hash.internal_order();
                let tip_changed = previous_tip.is_some_and(|previous| previous != tip);
                previous_tip = Some(tip);

                if tip_changed || work.template.submit_old == Some(false) {
                    store
                        .lock()
                        .expect("job store lock is never poisoned")
                        .retire_before(generation);
                }

                tracing::info!(
                    height = work.template.height,
                    transactions = work.template.transactions.len(),
                    tip_changed,
                    "new work",
                );

                if work_tx.send(Some(Arc::new(work))).is_err() {
                    return;
                }
            }
            Err(error) => {
                tracing::error!("{error}");
                sleep_secs(mining.retry_interval_secs).await;
                continue;
            }
        }

        if !mining.long_poll || repeated || unpaced {
            sleep_secs(mining.poll_interval_secs).await;
        }
    }
}

/// FKFC: the template with the developer fee output, if the fee is on and the
/// node agrees the changed block is valid; otherwise the node's template as it
/// came. A refusal switches the fee off for the rest of the run, except one
/// that only says the tip moved during the check.
async fn with_dev_fee(node: &NodeClient, template: BlockTemplate, dev_fee: &DevFee) -> BlockTemplate {
    if !dev_fee.active() {
        return template;
    }

    let changed = match dev_fee.apply(&template) {
        Ok(changed) => changed,
        Err(devfee::DevFeeError::Zero) => return template,
        Err(error) => {
            tracing::warn!(height = template.height, "dev fee not applied: {error}");
            return template;
        }
    };

    let block = match HeaderPrefix::new(&changed, [0u8; EXTRA_NONCE_LEN])
        .and_then(|prefix| prefix.job_blob().map(|blob| header::serialize_block(blob, &changed)))
    {
        Ok(block) => block,
        Err(error) => {
            tracing::warn!(%error, "dev fee not applied: could not assemble the block");
            return template;
        }
    };

    match node.propose_block(&hex::encode(&block)).await {
        Ok(ProposalOutcome::Valid) => {
            tracing::debug!(height = changed.height, "the node accepts the dev fee block");
            changed
        }
        Ok(outcome @ ProposalOutcome::Rejected(_)) if outcome.is_stale_tip() => {
            // A new block came in meanwhile: this template is stale anyway,
            // and the next one is checked as usual.
            tracing::info!(height = changed.height, "the tip moved during the dev fee check; this template goes out without the fee");
            template
        }
        Ok(ProposalOutcome::Rejected(reason)) => {
            dev_fee.mark_broken();
            tracing::error!(
                %reason,
                "the node would refuse a block with the dev fee in it: the dev fee is OFF until \
                 the bridge restarts, and every block pays your address in full. Please report \
                 this line",
            );
            template
        }
        Err(error) => {
            tracing::warn!(%error, "could not check the dev fee block with the node; serving this template without it");
            template
        }
    }
}

/// FKFC: prints the summary and the table to the log every `secs`, for a
/// bridge under systemd or with its output in a file.
async fn print_stats(
    stats: Arc<Stats>,
    live: Arc<Live>,
    dev_fee: Arc<DevFee>,
    logs: LogSink,
    secs: u64,
) {
    let mut interval = tokio::time::interval(Duration::from_secs(secs.max(1)));
    interval.tick().await;
    loop {
        interval.tick().await;
        let settings = live.get();
        let snap = stats.snapshot(settings.rolling_stats, settings.remove_disconnected);
        let mut text = String::new();
        for line in display::summary(&snap, &settings, dev_fee.percent(), VERSION) {
            text.push_str(&display::plain(&line));
            text.push('\n');
        }
        text.push('\n');
        for line in display::table(&snap, 160) {
            text.push_str(&display::plain(&line));
            text.push('\n');
        }
        logs.write_text(&text);
    }
}

/// FKFC: waits for Ctrl-C, SIGTERM, SIGHUP or SIGQUIT and says which, so a
/// bridge that stops always says why in its log.
async fn stop_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        async fn wait(kind: SignalKind) {
            match signal(kind) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        }

        tokio::select! {
            _ = tokio::signal::ctrl_c() => "interrupt (Ctrl-C)",
            () = wait(SignalKind::terminate()) => "SIGTERM",
            () = wait(SignalKind::hangup()) => "SIGHUP",
            () = wait(SignalKind::quit()) => "SIGQUIT",
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "interrupt (Ctrl-C)"
    }
}

/// Turns a template into work, fetching the RandomX key if it is not cached.
async fn build_work(
    node: &NodeClient,
    network: Network,
    template: BlockTemplate,
    seeds: &mut HashMap<u32, [u8; 32]>,
    stratum: &StratumConfig,
    generation: u64,
) -> Result<Work, BridgeError> {
    let network_target = header::check_template(&template, network)?;
    let algorithm = template
        .algorithm()
        .map_err(header::AssemblyError::UnknownAlgorithm)?;
    let seed_hash = seed_hash(node, &template, seeds).await?;

    Ok(Work {
        algorithm,
        seed_hash,
        network_target,
        share_target: share_target(network_target, stratum.share_difficulty),
        generation,
        template: Arc::new(template),
    })
}

/// Logs a template's algorithm when it differs from the previous work's
/// (`previous`), or on the first template: the switch to `rx/zecnero2` at NU2
/// and back after a reorganization below it, and a node that predates NU2.
fn log_algorithm(template: &BlockTemplate, previous: Option<Algorithm>) {
    let Ok(algorithm) = template.algorithm() else {
        return;
    };

    if previous == Some(algorithm) {
        return;
    }

    if template.algo.is_none() {
        tracing::warn!(
            height = template.height,
            "the node's template has no algo field, so the node predates NU2: serving rx/zecnero. \
             Update zecnerod before NU2, or it stops following the network there",
        );
    } else if previous.is_some() {
        tracing::info!(
            height = template.height,
            %algorithm,
            "the node's proof-of-work algorithm changed: new jobs are {algorithm}",
        );
    } else {
        tracing::info!(height = template.height, %algorithm, "proof-of-work algorithm");
    }
}

/// The RandomX key for a template's height (specification section 5.4.2).
///
/// The key is the hash of the block at `s(height)`, so the chain is what says
/// whether a key is right. The node's own `seedhash` is checked against that
/// block's hash and used once it agrees; without a `seedhash` the block's hash
/// is the key. While `getblockhash` fails, the node's key is used unchecked and
/// the check is retried on every template until the call answers.
///
/// A node that disagrees about either the seed height or the key is refused
/// rather than followed. Mining under the wrong key produces a miner that runs
/// and never lands a block, which no other part of the system would report.
///
/// `seeds` caches keys by seed height across calls; a pool serving the same
/// node keeps one for as long as it runs.
pub async fn seed_hash(
    node: &NodeClient,
    template: &BlockTemplate,
    seeds: &mut HashMap<u32, [u8; 32]>,
) -> Result<[u8; 32], BridgeError> {
    let height = template::seed_height(template.height);

    if let Some(node_height) = template.seed_height {
        if node_height != height {
            return Err(BridgeError::SeedHeightMismatch {
                block: template.height,
                node: node_height,
                bridge: height,
            });
        }
    }

    let Some(seed_hash) = template.seed_hash else {
        return block_key(node, height, seeds).await;
    };

    // A node that is consistently wrong contradicts nothing: one that sends
    // the key in display order sends the same wrong key every time. Only the
    // block it must be the hash of can tell the two apart.
    let key = match block_key(node, height, seeds).await {
        Ok(key) => key,
        Err(error) => {
            // Deliberately not fail-closed: a `getblockhash` outage must not
            // stop a bridge that is mining, even though it means trusting a
            // key nothing has checked until the call works again.
            tracing::warn!(
                %error,
                seed_height = height,
                "could not check the node's RandomX key against the chain, using it unchecked",
            );

            return Ok(seed_hash.0);
        }
    };

    if key != seed_hash.0 {
        return Err(BridgeError::SeedHashMismatch {
            height,
            block_hash: hex::encode(key),
            template: hex::encode(seed_hash.0),
        });
    }

    Ok(seed_hash.0)
}

/// The hash of the block at `height`, in the order RandomX consumes it.
///
/// Cached by seed height, so the node is asked once per epoch: the seed block
/// is at least 64 blocks below the tip and the reorganization limit of
/// specification section 8.1 is 20, so a cached hash can never be replaced.
async fn block_key(
    node: &NodeClient,
    height: u32,
    seeds: &mut HashMap<u32, [u8; 32]>,
) -> Result<[u8; 32], BridgeError> {
    if let Some(seed_hash) = seeds.get(&height) {
        return Ok(*seed_hash);
    }

    // `getblockhash` prints in display order; the key is the same bytes
    // reversed (specification section 5.4.2).
    let seed_hash = node.block_hash(height).await?.internal_order();
    seeds.insert(height, seed_hash);

    tracing::info!(
        seed_height = height,
        seed_hash = %hex::encode(seed_hash),
        "fetched a RandomX key",
    );

    Ok(seed_hash)
}

/// Waits for a number of seconds.
async fn sleep_secs(secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

/// Reverses 32 bytes, to print an internal-order value the way the node would.
fn reversed(mut bytes: [u8; 32]) -> [u8; 32] {
    bytes.reverse();

    bytes
}
