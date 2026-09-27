//! The bounded line reader a miner connection is read through: any byte stream,
//! in any split, gives lines no longer than `MAX_LINE`, or an error.
#![no_main]

use libfuzzer_sys::fuzz_target;
use zecnero_bridge::stratum::{read_line_bounded, MAX_LINE};

fuzz_target!(|data: &[u8]| {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        // A small read buffer exercises lines that span several fills.
        let mut reader = tokio::io::BufReader::with_capacity(7, data);
        let mut buffer = Vec::new();
        let mut total = 0usize;
        loop {
            match read_line_bounded(&mut reader, &mut buffer).await {
                Ok(Some(line)) => {
                    assert!(line.len() <= 3 * MAX_LINE + 3);
                    total += 1;
                    assert!(total <= data.len() + 1);
                }
                Ok(None) | Err(_) => break,
            }
            assert!(buffer.len() <= MAX_LINE + 1);
        }
    });
});
