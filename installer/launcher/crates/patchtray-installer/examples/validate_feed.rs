use patchtray_installer::{build_runtime_policy, generated};
use patchtray_installer_core::{
    authenticate_feed, ensure_secure_storage_roots, get_known_folder_local_appdata,
    parse_and_approve_feed, verify_locked_payload, LockedPayloadSink, RawFeedResponse,
    ResponseSink, RunDirectory,
};
use sha2::{Digest, Sha256};
use std::{env, fs, process::ExitCode};
use time::OffsetDateTime;

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 && args.len() != 5 {
        return Err("usage: validate_feed <manifest> <raw-signature> <now-unix> [payload]".into());
    }

    let manifest = fs::read(&args[1]).map_err(|error| error.to_string())?;
    let signature = fs::read(&args[2]).map_err(|error| error.to_string())?;
    let feed_id: String = Sha256::digest(&manifest)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let now = args[3]
        .parse::<i64>()
        .map_err(|_| "now-unix must be an integer".to_string())
        .and_then(|value| OffsetDateTime::from_unix_timestamp(value).map_err(|e| e.to_string()))?;
    let (policy, _) = build_runtime_policy().map_err(|error| format!("{error:?}"))?;
    let feed = authenticate_feed(
        RawFeedResponse {
            manifest_bytes: manifest,
            signature_bytes: signature,
            feed_id_header: feed_id.clone(),
        },
        &policy,
        now,
    )
    .map_err(|error| format!("{error:?}"))?;
    let payload =
        parse_and_approve_feed(feed, &policy, None).map_err(|error| format!("{error:?}"))?;
    if let Some(payload_path) = args.get(4) {
        let appdata = get_known_folder_local_appdata().map_err(|error| format!("{error:?}"))?;
        let (temp_root, _) =
            ensure_secure_storage_roots(&appdata).map_err(|error| format!("{error:?}"))?;
        let mut run_directory =
            RunDirectory::create_in_temp_root(&temp_root).map_err(|error| format!("{error:?}"))?;
        run_directory.arm_failure_cleanup();
        let mut sink = LockedPayloadSink::create(&run_directory, payload.size())
            .map_err(|error| format!("{error:?}"))?;
        sink.write_chunk(&fs::read(payload_path).map_err(|error| error.to_string())?)
            .map_err(|error| format!("{error:?}"))?;
        let locked = sink
            .finalize(&payload)
            .map_err(|error| format!("{error:?}"))?;
        verify_locked_payload(
            locked,
            policy.updater_keys(),
            generated::DURABLE_IDENTITY_EKU,
        )
        .map_err(|error| format!("{error:?}"))?;
    }
    println!("feed_id={feed_id} version={}", payload.version());
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
