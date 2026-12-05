//! Process composition: one zebra-network crawler per configured network, all
//! served as DNS zones on a single shared listener.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use color_eyre::eyre::{Context, Result, eyre};
use hickory_server::server::Server;
use metrics::gauge;
use tokio::net::{TcpListener, UdpSocket};
use zebra_chain::{chain_tip::ChainTip, parameters::Network};
use zebra_network::Version;

use crate::{
    build_info,
    config::{LoadedConfig, ZcashNetwork, ZoneConfig},
    crawl::{
        activation::{self, ActivationTarget},
        address_cache,
        chain_tip::SeederChainTip,
        initial_peers,
    },
    dns::{
        rate_limiter::RateLimiter,
        request_handler::{DnsRequestHandler, SeedZone},
    },
    health,
    metrics::{BUILD_INFO, LABEL_GIT_SHA, LABEL_NETWORK, LABEL_VERSION, MIN_PROTOCOL_VERSION},
};

struct DnsSockets {
    udp_socket: UdpSocket,
    tcp_listener: TcpListener,
}

/// Run the seeder until the DNS server exits or the process receives a shutdown signal.
pub(crate) async fn run(config: LoadedConfig) -> Result<()> {
    let LoadedConfig {
        settings: config,
        mut network_configs,
    } = config;
    let dns_sockets = bind_dns_sockets(config.dns.listen_addr).await?;

    let user_agent = build_info::user_agent();
    tracing::info!("User-Agent: {user_agent}");

    let mut seed_zones = Vec::with_capacity(config.zones.len());
    let mut crawler_guards = Vec::with_capacity(config.zones.len());

    for (network, zone) in &config.zones {
        let network_config = network_configs
            .remove(network)
            .ok_or_else(|| eyre!("validation derives a network config for every zone"))?;
        let (seed_zone, crawler_guard) =
            spawn_network_crawler(*network, zone, network_config, user_agent.clone()).await?;
        seed_zones.push(seed_zone);
        crawler_guards.push(crawler_guard);
    }

    let rate_limiter = config
        .rate_limit
        .as_ref()
        .map(RateLimiter::new)
        .transpose()?;

    if let Some(health_config) = &config.health {
        health::spawn(
            health_config.endpoint_addr,
            health_config.ready_threshold,
            seed_zones.iter().map(SeedZone::readiness).collect(),
        )
        .await?;
    }

    tracing::info!("Initializing DNS server on {}", config.dns.listen_addr);

    let request_handler = DnsRequestHandler::new(seed_zones, rate_limiter);
    let mut server = Server::new(request_handler);

    server.register_socket(dns_sockets.udp_socket);
    server.register_listener(dns_sockets.tcp_listener, Duration::from_secs(5), 32);

    tracing::info!("Seeder running. Press Ctrl+C or send SIGTERM to exit.");

    tokio::select! {
        biased;

        signal = shutdown_signal() => {
            let signal = signal?;
            tracing::info!(%signal, "received shutdown signal, cleaning up");
            tracing::info!("Cleanup complete");
        }
        dns_outcome = server.block_until_done() => {
            dns_outcome.wrap_err("DNS server crashed")?;
            tracing::info!("DNS server stopped, shutting down...");
        }
    }

    // Dropping each crawler guard aborts that network's crawl tasks.
    drop(crawler_guards);

    Ok(())
}

/// Start one network's crawler and wire its servable-peer cache to a seed zone.
///
/// Returns the seed zone the DNS handler serves and an opaque guard the caller
/// must keep alive; dropping the guard stops this network's crawl.
async fn spawn_network_crawler(
    network: ZcashNetwork,
    zone: &ZoneConfig,
    network_config: zebra_network::Config,
    user_agent: String,
) -> Result<(SeedZone, impl Send + 'static)> {
    let network_label = network.label();
    let CrawlerFloor {
        network: zcash_network,
        activation_target,
        confirmation_path,
        tip,
        min_protocol_version,
    } = crawler_floor(&network_config).await;

    tracing::info!(
        network = network_label,
        "Initializing zebra-network crawler"
    );

    // Dummy inbound service that rejects everything.
    let inbound_service = tower::service_fn(|_req: zebra_network::Request| async move {
        Ok::<zebra_network::Response, Box<dyn std::error::Error + Send + Sync + 'static>>(
            zebra_network::Response::Nil,
        )
    });

    tracing::info!(
        network = network_label,
        %min_protocol_version,
        activation_confirmed = tip.is_activation_confirmed(),
        "enforcing observed peer protocol-version floor"
    );
    gauge!(MIN_PROTOCOL_VERSION, LABEL_NETWORK => network_label)
        .set(f64::from(min_protocol_version.0));
    gauge!(
        BUILD_INFO,
        LABEL_VERSION => build_info::VERSION,
        LABEL_GIT_SHA => build_info::git_sha_label(),
        LABEL_NETWORK => network_label,
    )
    .set(1.0);

    let (peer_set, address_book, misbehavior_sender, _block_advertiser) = zebra_network::init(
        network_config,
        inbound_service,
        tip.clone(),
        user_agent.clone(),
    )
    .await;

    let servable_peers = address_cache::spawn(
        address_book.clone(),
        zcash_network.clone(),
        network_label,
        tip.clone(),
        activation_target.required_version,
    );
    // Only custom Testnet and TCASH zones list initial peers, and their
    // zebra-network configs have none, so this task is what brings them to the
    // crawler. It keeps re-dialing their failed addresses on TCASH zones, and
    // on a custom Testnet zone until the zone has peers to serve.
    let initial_peers = zone.resolved_initial_peers();
    let initial_peer_resolver = (!initial_peers.is_empty()).then(|| {
        initial_peers::spawn(
            address_book.clone(),
            initial_peers.to_vec(),
            network_label,
            redial_policy(network, &servable_peers),
        )
    });
    let activation_observer = activation::spawn(
        address_book,
        zcash_network,
        network_label,
        user_agent,
        tip,
        activation_target,
        confirmation_path,
    );

    let seed_zone = SeedZone::new(
        network,
        &zone.domain,
        &zone.nameserver,
        &zone.additional_nameservers,
        zone.ttl,
        servable_peers,
    )?;

    // Dropping this guard aborts the crawler, the activation observer, and the
    // initial peer resolver; `misbehavior_sender` also keeps zebra-network's
    // batch task alive.
    let crawler_guard = (
        peer_set,
        misbehavior_sender,
        activation_observer,
        initial_peer_resolver,
    );

    Ok((seed_zone, crawler_guard))
}

/// When a zone re-dials its configured peers' failed addresses: always on a
/// TCASH zone, whose configured peers are its only way into the network, and
/// on a custom Testnet zone until it has peers to serve.
fn redial_policy(
    network: ZcashNetwork,
    servable_peers: &tokio::sync::watch::Receiver<address_cache::ServablePeers>,
) -> initial_peers::RedialPolicy {
    match network {
        ZcashNetwork::TcashMainnet | ZcashNetwork::TcashTestnet => {
            initial_peers::RedialPolicy::Always
        }
        ZcashNetwork::Mainnet | ZcashNetwork::Testnet => {
            initial_peers::RedialPolicy::UntilServable(servable_peers.clone())
        }
    }
}

/// The network a crawler serves and the protocol floor it starts with.
pub(crate) struct CrawlerFloor {
    pub(crate) network: Network,
    pub(crate) activation_target: ActivationTarget,
    pub(crate) confirmation_path: Option<PathBuf>,
    pub(crate) tip: SeederChainTip,
    pub(crate) min_protocol_version: Version,
}

/// Derive a crawler's starting floor from its validated network config.
pub(crate) async fn crawler_floor(network_config: &zebra_network::Config) -> CrawlerFloor {
    let network = network_config.network.clone();
    let activation_target = ActivationTarget::latest(&network);
    let observed = activation::observes_activation(&network);
    let confirmation_path = observed
        .then(|| activation::confirmation_path(&network_config.cache_dir, &network))
        .flatten();
    let activation_confirmed = !observed
        || activation::load_confirmation(confirmation_path.as_deref(), activation_target).await;

    // Keep the previous upgrade's floor until independent observations confirm
    // that the compiled activation is safely buried, or load that exact
    // confirmation from the local cache after a restart. A custom Testnet
    // starts at the target's floor.
    let tip = SeederChainTip::new(activation_target, activation_confirmed);
    let min_protocol_version = Version::min_remote_for_height(&network, tip.best_tip_height());

    CrawlerFloor {
        network,
        activation_target,
        confirmation_path,
        tip,
        min_protocol_version,
    }
}

async fn bind_dns_sockets(listen_addr: SocketAddr) -> Result<DnsSockets> {
    let udp_socket = UdpSocket::bind(listen_addr)
        .await
        .wrap_err_with(|| dns_bind_error("UDP socket", listen_addr))?;
    let tcp_listener = TcpListener::bind(listen_addr)
        .await
        .wrap_err_with(|| dns_bind_error("TCP listener", listen_addr))?;

    tracing::info!("DNS sockets bound on {listen_addr}");

    Ok(DnsSockets {
        udp_socket,
        tcp_listener,
    })
}

fn dns_bind_error(socket_kind: &str, listen_addr: SocketAddr) -> String {
    let privileged_port_hint = if listen_addr.port() < 1024 {
        " This is a privileged port; run with permission to bind it or forward traffic to a high port."
    } else {
        ""
    };

    format!("failed to bind DNS {socket_kind} on {listen_addr}.{privileged_port_hint}")
}

#[cfg(unix)]
async fn shutdown_signal() -> Result<&'static str> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut sigterm =
        signal(SignalKind::terminate()).wrap_err("failed to install SIGTERM handler")?;

    tokio::select! {
        biased;

        _ = sigterm.recv() => Ok("SIGTERM"),
        signal_result = tokio::signal::ctrl_c() => {
            signal_result.wrap_err("failed to listen for Ctrl+C")?;
            Ok("SIGINT")
        }
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() -> Result<&'static str> {
    tokio::signal::ctrl_c()
        .await
        .wrap_err("failed to listen for Ctrl+C")?;
    Ok("SIGINT")
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use zebra_network::PeerAddrState;

    use super::*;
    use crate::config;

    /// A custom Testnet crawler dials its configured peer, which reaches it
    /// only through Zeeder's initial peer resolver: its zebra-network config
    /// lists no initial peers.
    ///
    /// The crawler starts from Zeeder's own configuration, with only its
    /// listener and crawl interval changed for the test. A local listener plays
    /// the node.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_custom_testnet_crawler_dials_its_configured_peer() -> Result<()> {
        let node = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let LoadedConfig {
            settings,
            mut network_configs,
        } = config::tests::load_custom_testnet(
            "seeder-dials-configured-peer",
            &[node.local_addr()?.to_string()],
        )?;
        let mut network_config = network_configs
            .remove(&ZcashNetwork::Testnet)
            .ok_or_else(|| eyre!("validation derives a network config for every zone"))?;
        network_config.listen_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        network_config.crawl_new_peer_interval = Duration::from_secs(1);

        let (_seed_zone, _crawler_guard) = tokio::time::timeout(
            Duration::from_secs(10),
            spawn_network_crawler(
                ZcashNetwork::Testnet,
                &settings.zones[&ZcashNetwork::Testnet],
                network_config,
                "/zeeder-test/".to_owned(),
            ),
        )
        .await??;

        let (_connection, dialer) =
            tokio::time::timeout(Duration::from_secs(10), node.accept()).await??;
        assert!(dialer.ip().is_loopback());
        Ok(())
    }

    /// A TCASH crawler's `version` message advertises no address: an
    /// unspecified IP and port 0, so the relay it dials learns no
    /// `<seeder IP>:<port>` to gossip.
    ///
    /// The crawler keeps its configured listener IP and advertised address;
    /// only the listener port is a free one, so the test can't collide with a
    /// local node. A local listener plays the relay and reads the raw message.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tcash_crawler_advertises_no_address_to_the_peers_it_dials() -> Result<()> {
        use tokio::io::AsyncReadExt;

        let node = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let LoadedConfig {
            settings,
            mut network_configs,
        } = config::tests::load_tcash_zone(
            "seeder-tcash-advertises-no-address",
            ZcashNetwork::TcashTestnet,
            &[node.local_addr()?.to_string()],
        )?;
        let mut network_config = network_configs
            .remove(&ZcashNetwork::TcashTestnet)
            .ok_or_else(|| eyre!("validation derives a network config for every zone"))?;
        let free_port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        assert!(network_config.listen_addr.ip().is_loopback());
        network_config.listen_addr.set_port(free_port);
        network_config.crawl_new_peer_interval = Duration::from_secs(1);
        network_config.cache_dir = zebra_network::CacheDir::disabled();

        let (_seed_zone, _crawler_guard) = tokio::time::timeout(
            Duration::from_secs(10),
            spawn_network_crawler(
                ZcashNetwork::TcashTestnet,
                &settings.zones[&ZcashNetwork::TcashTestnet],
                network_config,
                "/zeeder-test/".to_owned(),
            ),
        )
        .await??;

        let (mut connection, _) =
            tokio::time::timeout(Duration::from_secs(10), node.accept()).await??;
        let mut header = [0u8; 24];
        tokio::time::timeout(Duration::from_secs(10), connection.read_exact(&mut header)).await??;
        assert_eq!(&header[..4], &Network::new_tcash_testnet().magic().0);
        assert_eq!(&header[4..16], b"version\0\0\0\0\0");
        let length = usize::try_from(u32::from_le_bytes(header[16..20].try_into()?))?;
        let mut payload = vec![0u8; length];
        tokio::time::timeout(Duration::from_secs(10), connection.read_exact(&mut payload))
            .await??;

        // version (4), services (8), timestamp (8), addr_recv (26), then
        // addr_from: services (8), IPv6 or IPv4-mapped IP (16), port (2, big-endian).
        let ip = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&payload[54..70])?);
        let port = u16::from_be_bytes(payload[70..72].try_into()?);
        assert!(
            ip.to_ipv4_mapped()
                .map_or_else(|| ip.is_unspecified(), |ip| ip.is_unspecified()),
            "advertised IP {ip}"
        );
        assert_eq!(port, 0, "advertised port");
        Ok(())
    }

    /// Start an in-process TCASH or Zcash node on `network`: zebra-network's
    /// own listener and handshake, as in zebrad, on a loopback port.
    async fn start_node(network: Network) -> Result<(SocketAddr, impl Send + 'static)> {
        let mut config = zebra_network::Config {
            network,
            listen_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            cache_dir: zebra_network::CacheDir::disabled(),
            ..zebra_network::Config::default()
        };
        config.initial_mainnet_peers.clear();
        config.initial_testnet_peers.clear();
        let inbound = tower::service_fn(|_req: zebra_network::Request| async move {
            Ok::<_, Box<dyn std::error::Error + Send + Sync + 'static>>(
                zebra_network::Response::Nil,
            )
        });
        let (peer_set, address_book, misbehavior_sender, _block_advertiser) = zebra_network::init(
            config,
            inbound,
            zebra_chain::chain_tip::NoChainTip,
            "/tcash-zeeder-test-node/".to_owned(),
        )
        .await;
        let addr = address_book
            .lock()
            .map_err(|_| eyre!("node address book lock poisoned"))?
            .local_listener_socket_addr();

        Ok((addr, (peer_set, misbehavior_sender)))
    }

    /// Run a TCASH zone's crawler against `node` and return its record of it.
    ///
    /// The crawler is built as `spawn_network_crawler` builds it from Zeeder's
    /// configuration, except for a loopback listener and a fast crawl. Returns
    /// once `done` holds for the record, or the last record after `wait`.
    async fn crawl_node_from_tcash_zone(
        zone_network: ZcashNetwork,
        node: SocketAddr,
        wait: Duration,
        done: fn(&zebra_network::types::MetaAddr) -> bool,
    ) -> Result<Option<zebra_network::types::MetaAddr>> {
        let LoadedConfig {
            settings,
            mut network_configs,
        } = config::tests::load_tcash_zone(
            &format!("seeder-tcash-handshake-{}", node.port()),
            zone_network,
            &[node.to_string()],
        )?;
        let mut network_config = network_configs
            .remove(&zone_network)
            .ok_or_else(|| eyre!("validation derives a network config for every zone"))?;
        network_config.listen_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        network_config.crawl_new_peer_interval = Duration::from_secs(1);
        network_config.cache_dir = zebra_network::CacheDir::disabled();

        let floor = crawler_floor(&network_config).await;
        assert!(
            floor.tip.is_activation_confirmed(),
            "TCASH crawlers start at the current protocol floor"
        );
        let inbound = tower::service_fn(|_req: zebra_network::Request| async move {
            Ok::<_, Box<dyn std::error::Error + Send + Sync + 'static>>(
                zebra_network::Response::Nil,
            )
        });
        let (_peer_set, address_book, _misbehavior_sender, _block_advertiser) =
            zebra_network::init(
                network_config,
                inbound,
                floor.tip,
                "/zeeder-test/".to_owned(),
            )
            .await;
        let _resolver = initial_peers::spawn(
            address_book.clone(),
            settings.zones[&zone_network]
                .resolved_initial_peers()
                .to_vec(),
            zone_network.label(),
            initial_peers::RedialPolicy::Always,
        );

        let node = zebra_network::PeerSocketAddr::from(node);
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let entry = address_book
                .lock()
                .map_err(|_| eyre!("crawler address book lock poisoned"))?
                .get(node);
            if entry.as_ref().is_some_and(done) || tokio::time::Instant::now() >= deadline {
                return Ok(entry);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A TCASH Testnet crawler handshakes with a TCASH Testnet node, at the
    /// current protocol version.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tcash_testnet_crawler_handshakes_with_a_tcash_testnet_node() -> Result<()> {
        let (node, _node_guard) = start_node(Network::new_tcash_testnet()).await?;

        let entry = crawl_node_from_tcash_zone(
            ZcashNetwork::TcashTestnet,
            node,
            Duration::from_secs(30),
            |entry| entry.negotiated_version().is_some(),
        )
        .await?
        .ok_or_else(|| eyre!("the TCASH Testnet crawler never dialed the TCASH node"))?;

        assert_eq!(entry.last_connection_state(), PeerAddrState::Responded);
        assert_eq!(
            entry.negotiated_version(),
            Some(zebra_network::constants::CURRENT_NETWORK_PROTOCOL_VERSION)
        );
        Ok(())
    }

    /// A TCASH crawler dials, but never completes a handshake with, a Zcash
    /// node or a node of the other TCASH network: the network magic differs.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_tcash_crawler_refuses_zcash_and_other_tcash_nodes() -> Result<()> {
        for (zone, node_network) in [
            (ZcashNetwork::TcashTestnet, Network::new_default_testnet()),
            (ZcashNetwork::TcashMainnet, Network::Mainnet),
            (ZcashNetwork::TcashTestnet, Network::new_tcash_mainnet()),
        ] {
            let (node, _node_guard) = start_node(node_network.clone()).await?;
            let entry = crawl_node_from_tcash_zone(zone, node, Duration::from_secs(30), |entry| {
                entry.last_connection_state() == PeerAddrState::Failed
            })
            .await?
            .ok_or_else(|| eyre!("the {zone:?} crawler never dialed the {node_network} node"))?;
            assert_eq!(
                entry.last_connection_state(),
                PeerAddrState::Failed,
                "{zone:?} crawler vs a {node_network} node: {entry:?}"
            );
            assert_eq!(
                entry.negotiated_version(),
                None,
                "{zone:?} vs {node_network}"
            );
        }
        Ok(())
    }

    #[test]
    fn dns_bind_error_includes_configured_address() {
        let error = dns_bind_error(
            "UDP socket",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 19056),
        );

        assert!(error.contains("127.0.0.1:19056"));
        assert!(
            !error.contains("privileged port"),
            "high-port bind errors should not mention privileged ports"
        );
    }

    #[test]
    fn privileged_dns_bind_error_includes_hint() {
        let error = dns_bind_error(
            "UDP socket",
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 53),
        );

        assert!(error.contains("0.0.0.0:53"));
        assert!(
            error.contains("privileged port"),
            "port-53 bind errors should include an operator hint"
        );
    }
}
