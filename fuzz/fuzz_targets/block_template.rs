//! A `getblocktemplate` reply from the node: parsing, the template checks, and
//! header and block assembly for every network.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zecnero_bridge::config::Network;
use zecnero_bridge::job::header::{self, HeaderPrefix, EXTRA_NONCE_LEN};
use zecnero_bridge::job::target;
use zecnero_bridge::node::template::{seed_height, BlockTemplate};

fuzz_target!(|data: &[u8]| {
    let Ok(template) = serde_json::from_slice::<BlockTemplate>(data) else {
        return;
    };

    let _ = seed_height(template.height);
    let _ = header::n_time(&template);
    let _ = header::block_size(&template);

    for network in [Network::Mainnet, Network::Testnet, Network::Regtest] {
        let _ = target::to_target(template.bits.0, network);
        if let Ok(expanded) = header::check_template(&template, network) {
            let _ = target::stratum_target(expanded);
            let prefix = HeaderPrefix::new(&template, [0x5a; EXTRA_NONCE_LEN])
                .expect("a checked template has a time range");
            assert!(prefix.job_blob().is_ok());
            let pow_input = prefix.with_miner_nonce([1, 2, 3, 4]);
            let block = header::serialize_block(&pow_input, &template);
            assert_eq!(block.len(), header::block_size(&template));
            let _ = header::block_hash(&pow_input);
        }
    }
});
