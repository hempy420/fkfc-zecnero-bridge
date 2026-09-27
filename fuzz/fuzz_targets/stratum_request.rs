//! A miner's stratum line: the request envelope, every method's parameters,
//! and the hex fields of a submit.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zecnero_bridge::stratum::decode_array;
use zecnero_bridge::stratum::messages::{KeepalivedParams, LoginParams, Request, SubmitParams};

fuzz_target!(|data: &[u8]| {
    let Ok(line) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(request) = serde_json::from_str::<Request>(line) else {
        return;
    };

    let _ = serde_json::from_value::<LoginParams>(request.params.clone()).unwrap_or_default();
    let _ = serde_json::from_value::<KeepalivedParams>(request.params.clone());

    if let Ok(submit) = serde_json::from_value::<SubmitParams>(request.params) {
        if let Some(nonce) = decode_array::<4>(&submit.nonce) {
            assert_eq!(nonce.len() * 2, submit.nonce.len());
        }
        if let Some(result) = decode_array::<32>(&submit.result) {
            assert_eq!(result.len() * 2, submit.result.len());
        }
    }
});
