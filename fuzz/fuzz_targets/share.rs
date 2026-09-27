//! Targets and share checks: compact `nBits` expansion, the stratum target, the
//! share target of a difficulty, and the job store's accept path.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zecnero_bridge::config::Network;
use zecnero_bridge::job::share_target;
use zecnero_bridge::job::target::{self, hash_meets_target};
use zecnero_bridge::job::u256::U256;

fuzz_target!(|data: &[u8]| {
    if data.len() < 4 + 8 + 32 {
        return;
    }
    let n_bits = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let difficulty = u64::from_le_bytes(data[4..12].try_into().unwrap());
    let hash: [u8; 32] = data[12..44].try_into().unwrap();

    for network in [Network::Mainnet, Network::Testnet, Network::Regtest] {
        let Ok(network_target) = target::to_target(n_bits, network) else {
            continue;
        };
        assert!(!network_target.is_zero());
        assert!(network_target <= network.target_difficulty_limit());

        let share = share_target(network_target, Some(difficulty));
        assert!(share >= network_target);

        // A share target never lets a block through that the network target would not.
        if hash_meets_target(&hash, network_target) {
            assert!(hash_meets_target(&hash, share));
        }

        if let Ok(stratum) = target::stratum_target(share) {
            let truncated = U256::from(u64::from_le_bytes(stratum)) << 192;
            assert!(truncated <= share);
        }
    }
});
