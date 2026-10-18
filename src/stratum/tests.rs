//! Tests for the stratum wire shapes and the session's extra nonce.

use super::*;

use serde_json::json;

use crate::config::Network;

#[test]
fn a_login_is_parsed_and_any_credentials_are_accepted() {
    let line = r#"{"id":1,"jsonrpc":"2.0","method":"login","params":{"login":"anything","pass":"x","agent":"XMRig/6.26.0","rigid":"desk"}}"#;
    let request: Request = serde_json::from_str(line).unwrap();

    assert_eq!(request.method, "login");
    assert_eq!(request.id, Some(json!(1)));

    let params: LoginParams = serde_json::from_value(request.params).unwrap();

    assert_eq!(params.login, "anything");
    assert_eq!(params.agent, "XMRig/6.26.0");
    assert_eq!(params.rigid.as_deref(), Some("desk"));
}

#[test]
fn a_login_without_a_rig_id_still_parses() {
    let request: Request = serde_json::from_str(
        r#"{"id":1,"jsonrpc":"2.0","method":"login","params":{"login":"x","pass":"y","agent":"z"}}"#,
    )
    .unwrap();

    let params: LoginParams = serde_json::from_value(request.params).unwrap();

    assert_eq!(params.rigid, None);
}

#[test]
fn a_job_is_a_notification_with_no_identifier() {
    let job = JobParams {
        job_id: "0000000000000001".to_string(),
        algo: Algorithm::V1.name(),
        blob: "ab".repeat(140),
        target: "0000000000100000".to_string(),
        seed_hash: "cd".repeat(32),
        height: 4161,
    };

    let value = serde_json::to_value(Notification::job(job)).unwrap();

    assert_eq!(value["jsonrpc"], "2.0");
    assert_eq!(value["method"], "job");
    assert!(value.get("id").is_none(), "a notification has no id");

    let params = &value["params"];
    assert_eq!(params["algo"], "rx/zecnero");
    assert_eq!(params["height"], 4161);
    assert_eq!(params["blob"].as_str().unwrap().len(), 280);
    assert_eq!(params["seed_hash"].as_str().unwrap().len(), 64);
    assert_eq!(params["target"].as_str().unwrap().len(), 16);

    // Exactly the six fields of `docs/plans/bridge-miner-contract.md`
    // section 3: an extra one would be a field a pool has to explain.
    let mut keys: Vec<&String> = params.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        ["algo", "blob", "height", "job_id", "seed_hash", "target"]
    );
}

#[test]
fn a_login_reply_carries_the_session_id_and_the_first_job() {
    let job = JobParams {
        job_id: "1".to_string(),
        algo: Algorithm::V1.name(),
        blob: "00".repeat(140),
        target: "0000000000100000".to_string(),
        seed_hash: "00".repeat(32),
        height: 1,
    };

    let value = serde_json::to_value(Response::ok(
        json!(1),
        LoginResult {
            id: "abcd".to_string(),
            job,
            status: "OK",
            extensions: EXTENSIONS,
        },
    ))
    .unwrap();

    assert_eq!(value["id"], 1);
    assert_eq!(value["jsonrpc"], "2.0");
    assert!(value["error"].is_null());
    assert_eq!(value["result"]["id"], "abcd");
    assert_eq!(value["result"]["status"], "OK");
    assert_eq!(value["result"]["extensions"], json!(["algo", "keepalive"]));
    assert_eq!(value["result"]["job"]["algo"], "rx/zecnero");
}

#[test]
fn a_submit_is_parsed_with_and_without_the_algorithm() {
    let request: Request = serde_json::from_str(
        r#"{"id":7,"jsonrpc":"2.0","method":"submit","params":{"id":"abcd","job_id":"1","nonce":"01000000","result":"00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff","algo":"rx/zecnero"}}"#,
    )
    .unwrap();

    let params: SubmitParams = serde_json::from_value(request.params).unwrap();

    assert_eq!(params.id, "abcd");
    assert_eq!(params.nonce, "01000000");
    assert_eq!(params.algo.as_deref(), Some("rx/zecnero"));

    let request: Request = serde_json::from_str(
        r#"{"id":7,"jsonrpc":"2.0","method":"submit","params":{"id":"abcd","job_id":"1","nonce":"01000000","result":"00"}}"#,
    )
    .unwrap();

    let params: SubmitParams = serde_json::from_value(request.params).unwrap();

    assert_eq!(params.algo, None);
    assert_eq!(params.commitment, None);
}

#[test]
fn an_rx_zecnero2_submit_carries_the_commitment_as_result_and_the_hash_beside_it() {
    // XMRig's rx/zecnero2 submit: `result` is the commitment, compared with the
    // target, and `commitment` is the RandomX v2 hash, as for Monero's rx/2.
    let request: Request = serde_json::from_str(
        r#"{"id":8,"jsonrpc":"2.0","method":"submit","params":{"id":"abcd","job_id":"1","nonce":"01000000","result":"bc706607a849f329dc38fe4279ef62c1bafaa46a1aac3b6aeceb3b100bc1f30b","commitment":"2edbf5f4b3ab9dae56600a72ab3b2177ff1816044e98a669b098459189460e67","algo":"rx/zecnero2"}}"#,
    )
    .unwrap();

    let params: SubmitParams = serde_json::from_value(request.params).unwrap();

    assert_eq!(params.algo.as_deref(), Some("rx/zecnero2"));
    assert_eq!(
        params.commitment.as_deref(),
        Some("2edbf5f4b3ab9dae56600a72ab3b2177ff1816044e98a669b098459189460e67")
    );
    assert_eq!(
        Algorithm::from_name(params.algo.as_deref().unwrap()),
        Some(Algorithm::V2)
    );
}

#[test]
fn the_algorithm_names_are_the_miner_s() {
    assert_eq!(Algorithm::V1.name(), "rx/zecnero");
    assert_eq!(Algorithm::V2.name(), "rx/zecnero2");
    assert_eq!(Algorithm::default(), Algorithm::V1);
    assert_eq!(Algorithm::from_name("rx/zecnero"), Some(Algorithm::V1));
    assert_eq!(Algorithm::from_name("rx/zecnero2"), Some(Algorithm::V2));
    assert_eq!(Algorithm::from_name("rx/0"), None);
    assert_eq!(Algorithm::from_name("rx/2"), None);
    assert_eq!(Algorithm::V1.result_name(), "hash");
    assert_eq!(Algorithm::V2.result_name(), "commitment");
}

#[test]
fn a_login_s_algorithm_list_is_read_and_anything_else_is_ignored() {
    let params: LoginParams = serde_json::from_value(
        json!({"login": "x", "pass": "x", "agent": "XMRig/6.26.0", "algo": ["rx/zecnero", "rx/zecnero2"]}),
    )
    .unwrap();

    assert_eq!(
        params.algo.as_deref(),
        Some(["rx/zecnero".to_string(), "rx/zecnero2".to_string()].as_slice())
    );
    assert_eq!(params.lists(Algorithm::V1), Some(true));
    assert_eq!(params.lists(Algorithm::V2), Some(true));

    // A login that is not a list of algorithms leaves the rest readable and
    // says nothing about what the miner can mine.
    let params: LoginParams =
        serde_json::from_value(json!({"login": "x", "agent": "a", "algo": "rx/zecnero"})).unwrap();
    assert_eq!(params.algo, None);
    assert_eq!(params.lists(Algorithm::V1), None);

    let params: LoginParams = serde_json::from_value(json!({"login": "x"})).unwrap();
    assert_eq!(params.algo, None);
}

#[test]
fn a_rejection_carries_the_message_the_miner_shows() {
    let value = serde_json::to_value(Response::<()>::error(
        json!(7),
        "Low difficulty share".to_string(),
    ))
    .unwrap();

    assert_eq!(value["id"], 7);
    assert_eq!(value["error"]["code"], -1);
    assert_eq!(value["error"]["message"], "Low difficulty share");
    assert!(value.get("result").is_none());
}

#[test]
fn share_rejection_messages_are_the_contract_s() {
    use crate::job::ShareError;

    // `docs/plans/bridge-miner-contract.md` section 6.
    assert_eq!(ShareError::UnknownJob.to_string(), "Invalid job id");
    assert_eq!(ShareError::StaleJob.to_string(), "Job not found");
    assert_eq!(ShareError::DuplicateShare.to_string(), "Duplicate share");
    assert_eq!(
        ShareError::LowDifficulty.to_string(),
        "Low difficulty share"
    );
    assert_eq!(ShareError::InvalidShare.to_string(), "Invalid share");
}

#[test]
fn hex_of_the_wrong_length_is_not_a_share() {
    assert_eq!(decode_array::<4>("01000000"), Some([1, 0, 0, 0]));
    assert_eq!(decode_array::<4>("010000"), None);
    assert_eq!(decode_array::<4>("0100000000"), None);
    assert_eq!(decode_array::<4>(""), None);
    assert_eq!(decode_array::<4>("zzzzzzzz"), None);
    assert_eq!(decode_array::<32>(&"ab".repeat(32)), Some([0xab; 32]));
    assert_eq!(decode_array::<32>(&"ab".repeat(31)), None);
}

#[test]
fn a_session_issues_a_fresh_extra_nonce_for_every_job() {
    let mut session = Session::new();
    let first = session.next_extra_nonce();
    let second = session.next_extra_nonce();

    assert_eq!(first.len(), EXTRA_NONCE_LEN);
    assert_ne!(first, second);

    // The connection's own prefix is stable, so one miner's work is
    // distinguishable from another's even if the counters line up.
    assert_eq!(first[0..4], second[0..4]);
    assert_eq!(first[4..8], 1u32.to_le_bytes());
    assert_eq!(second[4..8], 2u32.to_le_bytes());

    // Two connections do not share a prefix.
    let mut other = Session::new();
    assert_ne!(session.extra_nonce_prefix, other.extra_nonce_prefix);
    assert_ne!(first, other.next_extra_nonce());
}

#[test]
fn a_session_identifier_is_not_guessable_or_shared() {
    let first = Session::new();
    let second = Session::new();

    assert_eq!(first.id.len(), 16);
    assert_ne!(first.id, second.id);
    assert!(!first.logged_in);
}

#[test]
fn an_issued_job_has_a_zero_miner_nonce_and_the_session_s_extra_nonce() {
    use crate::job::header::tests::template;
    use crate::job::header::{EXTRA_NONCE_OFFSET, NONCE_OFFSET};
    use crate::job::{header, Work};
    use std::sync::Arc;

    let template = template();
    let network_target = header::check_template(&template, Network::Mainnet).unwrap();
    let work = Arc::new(Work {
        algorithm: Algorithm::V1,
        template: Arc::new(template),
        seed_hash: [0x22; 32],
        network_target,
        share_target: network_target,
        generation: 1,
    });

    let store = Mutex::new(crate::job::JobStore::new(4, 4));
    let mut session = Session::new();
    let job = session.issue_job(&work, &store).unwrap();

    assert_eq!(job.algo, Algorithm::V1.name());
    assert_eq!(job.height, work.template.height);
    assert_eq!(job.seed_hash, hex::encode([0x22; 32]));
    assert_eq!(job.target, "0000000000100000");

    let blob = hex::decode(&job.blob).unwrap();
    assert_eq!(blob.len(), 140);
    assert_eq!(&blob[NONCE_OFFSET..EXTRA_NONCE_OFFSET], [0u8; 4]);
    assert_eq!(
        &blob[EXTRA_NONCE_OFFSET..EXTRA_NONCE_OFFSET + 4],
        session.extra_nonce_prefix
    );
}

#[tokio::test]
async fn request_lines_are_read_one_at_a_time_up_to_the_limit() {
    let input = format!("{{\"id\":1}}\r\n\n{}\nlast", "x".repeat(MAX_LINE));
    let mut reader = tokio::io::BufReader::new(input.as_bytes());
    let mut buffer = Vec::new();

    let mut lines = vec![];
    while let Some(line) = read_line_bounded(&mut reader, &mut buffer).await.unwrap() {
        lines.push(line);
    }

    assert_eq!(lines, ["{\"id\":1}", "", &"x".repeat(MAX_LINE), "last"]);
}

#[tokio::test]
async fn a_request_line_without_a_newline_cannot_grow_without_bound() {
    let input = vec![b'x'; 10 * MAX_LINE];
    let mut reader = tokio::io::BufReader::new(&input[..]);
    let mut buffer = Vec::new();

    let error = read_line_bounded(&mut reader, &mut buffer)
        .await
        .unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(buffer.len() <= MAX_LINE + 1);
}

/// A server over the template fixture, whose share target every hash meets,
/// with a node that is never reached: no share in these tests is a block.
fn server() -> Server {
    server_with_sender().0
}

/// A server, and the sender of the work it serves. A test that drives the whole
/// [`session`] loop keeps the sender, so `work.changed()` does not fire at once
/// and end the session before the miner is served.
fn server_with_sender() -> (Server, watch::Sender<Option<Arc<Work>>>) {
    server_configured(|_| {})
}

/// [`server_with_sender`], with the stratum configuration changed before the
/// server (and so its [`Peers`] limits) is built.
fn server_configured(
    tweak: impl FnOnce(&mut StratumConfig),
) -> (Server, watch::Sender<Option<Arc<Work>>>) {
    use crate::config::NodeConfig;
    use crate::job::header::tests::template;
    use crate::job::{header, Work};
    use crate::node::NodeClient;
    use crate::pow::Verifier;

    let template = template();
    let network_target = header::check_template(&template, Network::Mainnet).unwrap();
    let work = Arc::new(Work {
        algorithm: Algorithm::V1,
        template: Arc::new(template),
        seed_hash: [0x22; 32],
        network_target,
        share_target: crate::job::u256::U256::MAX,
        generation: 1,
    });

    let node = NodeClient::new(&NodeConfig {
        // Port 1: nothing serves it.
        rpc_url: "http://127.0.0.1:1".to_string(),
        rpc_user: Some("zecnero".to_string()),
        rpc_password: Some("test".to_string()),
        ..NodeConfig::default()
    })
    .unwrap();

    let mut config = StratumConfig::default();
    tweak(&mut config);
    let (keep_jobs, per_connection) = config.job_limits();
    let (work_tx, work_rx) = watch::channel(Some(work));

    let server = Server::new(
        Arc::new(Mutex::new(JobStore::new(keep_jobs, per_connection))),
        work_rx,
        Arc::new(node),
        config,
        Verifier::start().unwrap(),
    );

    (server, work_tx)
}

/// A `login` request.
fn login_request(id: u64) -> Request {
    serde_json::from_value(json!({
        "id": id,
        "method": "login",
        "params": {"login": "x", "pass": "x", "agent": "XMRig/6.26.0"},
    }))
    .unwrap()
}

#[tokio::test]
async fn forty_logins_on_one_connection_leave_another_miner_s_job_good() {
    let server = server();

    let mut other = Session::new();
    let mut work = server.work.clone();
    let reply: Value =
        serde_json::from_str(&login(login_request(1), &mut other, &server, &mut work).unwrap())
            .unwrap();
    let theirs = reply["result"]["job"].clone();

    // One connection logs in forty times. It is given one job, and every
    // later login is answered with that job.
    let mut busy = Session::new();
    let mut work = server.work.clone();
    let mut job_ids = std::collections::HashSet::new();

    for id in 0..40 {
        let reply: Value =
            serde_json::from_str(&login(login_request(id), &mut busy, &server, &mut work).unwrap())
                .unwrap();
        assert_eq!(reply["result"]["status"], "OK");
        assert_eq!(reply["result"]["id"], busy.id);
        job_ids.insert(
            reply["result"]["job"]["job_id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }

    assert_eq!(job_ids.len(), 1, "a repeated login cuts no new job");
    assert_eq!(server.store.lock().unwrap().held_by(&busy.id), 1);

    // The other miner's job still takes a share, hashed for real.
    let nonce = [5u8, 0, 0, 0];
    let mut input = hex::decode(theirs["blob"].as_str().unwrap()).unwrap();
    input[108..112].copy_from_slice(&nonce);
    let vm =
        crate::pow::build_vm(Algorithm::V1, crate::pow::build_cache(&[0x22; 32]).unwrap()).unwrap();
    let hash = crate::pow::hash(&vm, &input).unwrap();

    let submit_request: Request = serde_json::from_value(json!({
        "id": 2,
        "method": "submit",
        "params": {
            "id": other.id,
            "job_id": theirs["job_id"],
            "nonce": hex::encode(nonce),
            "result": hex::encode(hash),
            "algo": "rx/zecnero",
        },
    }))
    .unwrap();

    let reply: Value =
        serde_json::from_str(&submit(submit_request, json!(2), &mut other, &server).await).unwrap();
    assert_eq!(reply["result"]["status"], "OK", "{reply}");
    assert!(!other.closing);
}

/// Logs `session` in and returns its first job.
fn logged_in(server: &Server, session: &mut Session, request: Request) -> Value {
    let mut work = server.work.clone();
    let reply: Value =
        serde_json::from_str(&login(request, session, server, &mut work).unwrap()).unwrap();

    reply["result"]["job"].clone()
}

/// Submits `result` for `job` with the miner nonce `[nonce, 0, 0, 0]`, and
/// returns the reply's error message, or its status.
async fn send(
    server: &Server,
    session: &mut Session,
    job: &Value,
    nonce: u8,
    result: [u8; 32],
    algo: Option<&str>,
) -> String {
    let mut params = json!({
        "id": session.id,
        "job_id": job["job_id"],
        "nonce": hex::encode([nonce, 0, 0, 0]),
        "result": hex::encode(result),
    });

    if let Some(algo) = algo {
        params["algo"] = json!(algo);
    }

    send_params(server, session, params).await
}

/// Submits a share with `params` as the miner wrote them, and returns the
/// reply's error message, or its status.
async fn send_params(server: &Server, session: &mut Session, params: Value) -> String {
    let request: Request =
        serde_json::from_value(json!({"id": 2, "method": "submit", "params": params})).unwrap();
    let reply: Value =
        serde_json::from_str(&submit(request, json!(2), session, server).await).unwrap();

    reply["error"]["message"]
        .as_str()
        .or_else(|| reply["result"]["status"].as_str())
        .unwrap()
        .to_string()
}

/// The RandomX hash of `job`'s blob with the miner nonce `[nonce, 0, 0, 0]`.
fn job_hash(job: &Value, nonce: u8) -> [u8; 32] {
    let mut input = hex::decode(job["blob"].as_str().unwrap()).unwrap();
    input[108..112].copy_from_slice(&[nonce, 0, 0, 0]);
    let vm =
        crate::pow::build_vm(Algorithm::V1, crate::pow::build_cache(&[0x22; 32]).unwrap()).unwrap();

    crate::pow::hash(&vm, &input).unwrap()
}

#[tokio::test]
async fn bad_shares_short_of_five_in_a_row_keep_the_connection() {
    let server = server();
    let mut miner = Session::new();
    let job = logged_in(&server, &mut miner, login_request(1));

    // A zero result meets the share target, and is not the hash of the blob.
    for nonce in 1..=4 {
        let reply = send(
            &server,
            &mut miner,
            &job,
            nonce,
            [0; 32],
            Some("rx/zecnero"),
        )
        .await;
        assert_eq!(reply, "Invalid share");
        assert!(!miner.closing);
    }

    // An accepted share starts the count again.
    let good = job_hash(&job, 9);
    let reply = send(&server, &mut miner, &job, 9, good, Some("rx/zecnero")).await;
    assert_eq!(reply, "OK");

    for nonce in 10..=13 {
        let reply = send(
            &server,
            &mut miner,
            &job,
            nonce,
            [0; 32],
            Some("rx/zecnero"),
        )
        .await;
        assert_eq!(reply, "Invalid share");
        assert!(!miner.closing);
    }

    assert_eq!(miner.bad_shares, 4);
}

#[tokio::test]
async fn the_fifth_bad_share_in_a_row_closes_the_connection_after_its_reply() {
    let server = server();
    let mut miner = Session::new();
    let job = logged_in(&server, &mut miner, login_request(1));

    for nonce in 1..=4 {
        let reply = send(
            &server,
            &mut miner,
            &job,
            nonce,
            [0; 32],
            Some("rx/zecnero"),
        )
        .await;
        assert_eq!(reply, "Invalid share");
    }

    assert!(!miner.closing);

    // The fifth is still answered: the session closes the connection once
    // this reply is written.
    let reply = send(&server, &mut miner, &job, 5, [0; 32], Some("rx/zecnero")).await;
    assert_eq!(reply, "Invalid share");
    assert!(miner.closing);
}

#[tokio::test]
async fn late_and_repeated_shares_neither_count_nor_reset_the_count() {
    let server = server();
    let mut miner = Session::new();
    let old = logged_in(&server, &mut miner, login_request(1));

    for nonce in 1..=4 {
        let reply = send(
            &server,
            &mut miner,
            &old,
            nonce,
            [0; 32],
            Some("rx/zecnero"),
        )
        .await;
        assert_eq!(reply, "Invalid share");
    }

    let reply = send(&server, &mut miner, &old, 1, [0; 32], Some("rx/zecnero")).await;
    assert_eq!(reply, "Duplicate share");

    // Newer work makes the first job late.
    let current = server.work.borrow().clone().unwrap();
    let newer = Arc::new(Work {
        generation: 2,
        ..(*current).clone()
    });
    let new_job = serde_json::to_value(miner.issue_job(&newer, &server.store).unwrap()).unwrap();
    server.store.lock().unwrap().retire_before(2);

    for nonce in 20..=29 {
        let reply = send(
            &server,
            &mut miner,
            &old,
            nonce,
            [0; 32],
            Some("rx/zecnero"),
        )
        .await;
        assert_eq!(reply, "Job not found");
    }

    assert!(!miner.closing);
    assert_eq!(miner.bad_shares, 4);

    // The next bad share is the fifth in a row.
    let reply = send(
        &server,
        &mut miner,
        &new_job,
        1,
        [0; 32],
        Some("rx/zecnero"),
    )
    .await;
    assert_eq!(reply, "Invalid share");
    assert!(miner.closing);
}

#[tokio::test]
async fn unreadable_fields_and_another_algorithm_are_bad_shares() {
    let server = server();

    // Before login a share is refused, and is not counted.
    let mut stranger = Session::new();
    let reply = send_params(
        &server,
        &mut stranger,
        json!({"id": "x", "job_id": "1", "nonce": "01000000", "result": "00".repeat(32)}),
    )
    .await;
    assert_eq!(reply, "Unauthenticated");
    assert_eq!(stranger.bad_shares, 0);

    let mut miner = Session::new();
    let job = logged_in(&server, &mut miner, login_request(1));
    let id = miner.id.clone();

    // A share named for an algorithm other than rx/zecnero.
    let reply = send(&server, &mut miner, &job, 1, [0; 32], Some("rx/0")).await;
    assert_eq!(reply, "Unauthenticated");

    // A nonce that is not four bytes, a result that is not hex, and fields
    // that are not a share at all.
    let reply = send_params(
        &server,
        &mut miner,
        json!({"id": id, "job_id": job["job_id"], "nonce": "01", "result": "00".repeat(32)}),
    )
    .await;
    assert_eq!(reply, "Malformed share");

    let reply = send_params(
        &server,
        &mut miner,
        json!({"id": id, "job_id": job["job_id"], "nonce": "01000000", "result": "zz"}),
    )
    .await;
    assert_eq!(reply, "Malformed share");
    assert_eq!(miner.bad_shares, 3);
    assert!(!miner.closing);

    let reply = send_params(&server, &mut miner, json!({"id": id})).await;
    assert_eq!(reply, "Malformed share");

    // A wrong hash is the fifth in a row.
    let reply = send(&server, &mut miner, &job, 2, [0; 32], None).await;
    assert_eq!(reply, "Invalid share");
    assert_eq!(miner.bad_shares, 5);
    assert!(miner.closing);
}

#[test]
fn miner_text_is_kept_without_control_characters_and_cut_to_64() {
    assert_eq!(printable("rig-1"), "rig-1");
    assert_eq!(
        printable("rig\nfound a block\r\t\u{1b}[31m"),
        "rigfound a block[31m"
    );
    assert_eq!(
        printable(&"\u{e9}".repeat(100)).chars().count(),
        MAX_MINER_TEXT
    );
}

/// Log output written to memory.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Everything this test binary logs from the first call on. A global
/// subscriber: a thread-local one misses events while other tests run.
fn captured_log() -> Captured {
    static LOG: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();

    LOG.get_or_init(|| {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other global subscriber");

        captured
    })
    .clone()
}

#[tokio::test]
async fn a_newline_in_a_miner_s_label_cannot_start_a_log_line() {
    let log = captured_log();
    let server = server();
    let mut session = Session::new();
    let mut work = server.work.clone();
    let forged = "found a block height=1";

    let request: Request = serde_json::from_value(json!({
        "id": 1,
        "method": "login",
        "params": {
            "login": format!("rig\n{forged}"),
            "pass": "x",
            "agent": format!("XMRig/6.26.0\n{forged}"),
        },
    }))
    .unwrap();
    login(request, &mut session, &server, &mut work).unwrap();
    assert_eq!(session.label, format!("rig{forged}"));

    // A method and a job identifier with a newline, which are logged too.
    let unknown = json!({"id": 2, "method": format!("nope\n{forged}"), "params": {}});
    handle_request(&unknown.to_string(), &mut session, &server, &mut work).await;

    let share = json!({
        "id": 3,
        "method": "submit",
        "params": {
            "id": session.id,
            "job_id": format!("x\n{forged}"),
            "nonce": "01000000",
            "result": "00".repeat(32),
        },
    });
    let reply = handle_request(&share.to_string(), &mut session, &server, &mut work).await;
    assert!(reply.unwrap().contains("Invalid job id"));

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains(&format!("miner=rig{forged}")), "{log}");
    assert!(log.contains(&format!("method=nope{forged}")), "{log}");
    assert!(log.contains(&format!("job_id=x{forged}")), "{log}");
    assert!(!log.lines().any(|line| line.starts_with(forged)), "{log}");
}

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::net::TcpStream;

/// A source address for the per-address tests.
fn ip(last: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(127, 0, 0, last))
}

#[test]
fn an_address_over_its_connection_limit_is_refused() {
    let peers = Peers::new(100, 2, 20, Duration::from_secs(600));
    let now = Instant::now();

    assert!(peers.admit(ip(1), now).is_ok());
    assert!(peers.admit(ip(1), now).is_ok());
    assert_eq!(peers.admit(ip(1), now), Err(Rejection::TooManyForAddress));

    // Another address still has room.
    assert!(peers.admit(ip(2), now).is_ok());

    // A released connection frees a slot for the first address.
    peers.release(ip(1), now);
    assert!(peers.admit(ip(1), now).is_ok());
}

#[test]
fn the_total_connection_limit_is_enforced_across_addresses() {
    let peers = Peers::new(1, 8, 20, Duration::from_secs(600));
    let now = Instant::now();

    assert!(peers.admit(ip(1), now).is_ok());
    assert_eq!(peers.admit(ip(2), now), Err(Rejection::Full));
}

#[test]
fn an_address_is_banned_after_too_many_bad_shares_and_the_ban_expires() {
    let ban = Duration::from_secs(600);
    let peers = Peers::new(100, 8, 3, ban);
    let now = Instant::now();

    peers.admit(ip(1), now).unwrap();
    assert!(!peers.record_bad_share(ip(1), now));
    assert!(!peers.record_bad_share(ip(1), now));
    assert!(
        peers.record_bad_share(ip(1), now),
        "the third bad share bans it"
    );

    // A banned address is refused a new connection.
    assert_eq!(peers.admit(ip(1), now), Err(Rejection::Banned));

    // After the ban it is admitted again.
    let later = now + ban + Duration::from_secs(1);
    assert!(peers.admit(ip(1), later).is_ok());
}

#[test]
fn an_accepted_share_clears_an_address_s_bad_share_count() {
    let peers = Peers::new(100, 8, 3, Duration::from_secs(600));
    let now = Instant::now();

    peers.admit(ip(1), now).unwrap();
    peers.record_bad_share(ip(1), now);
    peers.record_bad_share(ip(1), now);
    peers.record_good_share(ip(1));

    assert!(!peers.record_bad_share(ip(1), now));
    assert!(!peers.record_bad_share(ip(1), now));
    assert!(
        peers.record_bad_share(ip(1), now),
        "the count restarted after the accepted share",
    );
}

#[test]
fn ban_off_never_bans() {
    let peers = Peers::new(100, 8, 0, Duration::from_secs(600));
    let now = Instant::now();

    for _ in 0..1000 {
        assert!(!peers.record_bad_share(ip(1), now));
    }
}

/// A connected pair: a client, and the server side of its connection.
async fn connected_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = TcpStream::connect(addr).await.unwrap();
    let (server_side, _) = listener.accept().await.unwrap();

    (client, server_side)
}

#[tokio::test]
async fn a_connection_that_never_logs_in_is_closed_after_the_login_timeout() {
    let (mut server, _work_tx) = server_with_sender();
    server.config.login_timeout_secs = 1;

    let (mut client, server_side) = connected_pair().await;
    let handle = tokio::spawn(async move {
        let mut connection = Session::new();
        session(server_side, &server, &mut connection).await
    });

    // The client sends nothing; the server closes it within the login timeout.
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(5), client.read(&mut byte))
        .await
        .expect("the bridge closed the connection before the test timed out")
        .unwrap();

    assert_eq!(read, 0, "the bridge closed the idle connection");
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_logged_in_connection_is_closed_after_the_idle_timeout() {
    let (mut server, _work_tx) = server_with_sender();
    server.config.idle_timeout_secs = 1;
    server.config.login_timeout_secs = 10;

    let (client, server_side) = connected_pair().await;
    let (read_half, mut write_half) = client.into_split();
    let mut reader = BufReader::new(read_half);

    let handle = tokio::spawn(async move {
        let mut connection = Session::new();
        session(server_side, &server, &mut connection).await
    });

    write_half
        .write_all(
            b"{\"id\":1,\"method\":\"login\",\"params\":{\"login\":\"x\",\"pass\":\"x\",\"agent\":\"XMRig\"}}\n",
        )
        .await
        .unwrap();

    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.contains("\"result\""), "{line}");

    // The miner then sends nothing, and is closed within the idle timeout.
    line.clear();
    let read = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("the bridge closed the connection before the test timed out")
        .unwrap();

    assert_eq!(read, 0, "the bridge closed the idle connection: {line}");
    handle.await.unwrap().unwrap();
}

/// A writer that never makes progress, to prove the write timeout fires.
struct PendingWriter;

impl tokio::io::AsyncWrite for PendingWriter {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        _: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Pending
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Pending
    }
}

#[tokio::test]
async fn a_write_that_never_completes_times_out() {
    let mut writer = PendingWriter;
    let error = write_line(&mut writer, "x", Duration::from_millis(50))
        .await
        .unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

/// A listener that returns `errors` accept errors before delegating to a real
/// one, so a test can prove `serve_with` survives them.
struct FlakyListener {
    inner: TcpListener,
    errors: AtomicUsize,
}

impl Accept for FlakyListener {
    async fn accept(&self) -> std::io::Result<(TcpStream, std::net::SocketAddr)> {
        if self.errors.load(Ordering::SeqCst) > 0 {
            self.errors.fetch_sub(1, Ordering::SeqCst);
            tokio::task::yield_now().await;

            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "injected accept error",
            ));
        }

        self.inner.accept().await
    }
}

#[tokio::test]
async fn serve_keeps_running_after_an_accept_error() {
    let (server, _work_tx) = server_with_sender();
    let server = Arc::new(server);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let flaky = FlakyListener {
        inner: listener,
        errors: AtomicUsize::new(3),
    };

    tokio::spawn(serve_with(flaky, server, Duration::from_millis(10)));

    // Once the injected errors are past, the bridge accepts a miner and answers
    // its login: it did not stop on the errors.
    let stream = TcpStream::connect(addr).await.unwrap();
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    write_half
        .write_all(
            b"{\"id\":1,\"method\":\"login\",\"params\":{\"login\":\"x\",\"pass\":\"x\",\"agent\":\"XMRig\"}}\n",
        )
        .await
        .unwrap();

    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("the bridge answered after the accept errors")
        .unwrap();

    assert!(line.contains("\"result\""), "{line}");
}

#[tokio::test]
async fn an_address_over_the_limit_is_refused_by_serve() {
    let (server, _work_tx) = server_configured(|config| config.max_connections_per_address = 1);
    let server = Arc::new(server);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(serve_with(listener, server, Duration::from_millis(10)));

    // The first connection is served and answers a login.
    let first = TcpStream::connect(addr).await.unwrap();
    let (read_half, mut write_half) = first.into_split();
    let mut reader = BufReader::new(read_half);
    write_half
        .write_all(
            b"{\"id\":1,\"method\":\"login\",\"params\":{\"login\":\"x\",\"pass\":\"x\",\"agent\":\"XMRig\"}}\n",
        )
        .await
        .unwrap();
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.contains("\"result\""), "{line}");

    // A second connection from the same address is admitted at the TCP level
    // and then closed without a reply.
    let second = TcpStream::connect(addr).await.unwrap();
    let (second_read, _second_write) = second.into_split();
    let mut second_reader = BufReader::new(second_read);
    let mut closed = String::new();
    let read = tokio::time::timeout(Duration::from_secs(5), second_reader.read_line(&mut closed))
        .await
        .expect("the refused connection was closed")
        .unwrap();

    assert_eq!(read, 0, "the second connection was refused and closed");
}

#[test]
fn bad_shares_add_up_across_one_connection_at_a_time_and_old_entries_are_pruned() {
    let ban = Duration::from_secs(600);
    let peers = Peers::new(100, 8, 3, ban);
    let now = Instant::now();

    // One connection at a time: admit, one bad share, release.
    for round in 0..2 {
        peers.admit(ip(1), now).unwrap();
        assert!(!peers.record_bad_share(ip(1), now), "round {round}");
        peers.release(ip(1), now);
    }

    peers.admit(ip(1), now).unwrap();
    assert!(
        peers.record_bad_share(ip(1), now),
        "the third bad share, on the third connection, bans the address",
    );
    peers.release(ip(1), now);
    assert_eq!(peers.admit(ip(1), now), Err(Rejection::Banned));

    // Once the ban and its window are over, an address that never comes back
    // is forgotten, so the table stays bounded.
    let later = now + ban * 2 + PRUNE_INTERVAL;
    peers.admit(ip(2), later).unwrap();
    assert_eq!(
        peers.tracked(),
        1,
        "only the address with a connection is kept"
    );
}

#[tokio::test]
async fn a_share_for_the_other_algorithm_neither_counts_nor_resets_an_address_s_bad_shares() {
    let (server, _work_tx) = server_configured(|config| config.ban_after_bad_shares = 3);
    let mut miner = Session::new();
    let job = logged_in(&server, &mut miner, login_request(1));

    // A name the bridge does not serve is an unreadable share, counted by the
    // connection and by its address.
    for nonce in 1..=2 {
        let reply = send(&server, &mut miner, &job, nonce, [0; 32], Some("rx/0")).await;
        assert_eq!(reply, "Unauthenticated");
    }

    // The job is rx/zecnero's. A share named for rx/zecnero2 is refused before
    // it is hashed or its nonce is recorded, so it costs the bridge no more
    // than a late share and, like one, counts toward neither limit.
    for nonce in 3..=12 {
        let reply = send(
            &server,
            &mut miner,
            &job,
            nonce,
            [0; 32],
            Some("rx/zecnero2"),
        )
        .await;
        assert_eq!(reply, "Wrong algorithm");
        assert!(!miner.closing);
    }

    assert_eq!(miner.bad_shares, 2);

    // The address's third bad share bans it, short of the five in a row that
    // close a connection on their own.
    let reply = send(&server, &mut miner, &job, 13, [0; 32], Some("rx/0")).await;
    assert_eq!(reply, "Unauthenticated");
    assert!(miner.closing);
    assert_eq!(
        server.peers.admit(miner.addr, Instant::now()),
        Err(Rejection::Banned)
    );
}
