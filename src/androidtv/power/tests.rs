use super::*;
use crate::{androidtv::TclManager, protobuf as pb, test_support::Directory};
use rustls::{
    RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    server::WebPkiClientVerifier,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
};

#[derive(Clone, Copy)]
enum Recheck {
    Off,
    On,
    WrongIdentity,
    MissingPower,
    ProtocolError,
}

fn fixture(
    recheck: Recheck,
    stall_notification: bool,
    power: bool,
) -> Result<(SocketAddr, String, thread::JoinHandle<Result<()>>)> {
    let cert = CertificateDer::from_pem_slice(include_bytes!(
        "../../../tests/fixtures/media/test-cert.pem"
    ))?;
    let pin = Sha256::digest(cert.as_ref())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let key = PrivateKeyDer::from_pem_slice(include_bytes!(
        "../../../tests/fixtures/media/test-key.pem"
    ))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone())?;
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone()).build()?;
    let config = Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![cert], key)?,
    );
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let address = listener.local_addr()?;
    let worker = thread::spawn(move || -> Result<()> {
        for index in 0..2 {
            let deadline = Instant::now() + Duration::from_secs(5);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(failure) if failure.kind() == std::io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            return Err(error("Expected pinned recheck connection"));
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(failure) => return Err(failure.into()),
                }
            };
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            socket.set_write_timeout(Some(Duration::from_secs(3)))?;
            let mut stream = StreamOwned::new(ServerConnection::new(config.clone())?, socket);
            let mut info = Vec::new();
            pb::bytes(
                1,
                if index == 1 && matches!(recheck, Recheck::WrongIdentity) {
                    b"Wrong TV"
                } else {
                    b"Smart TV"
                },
                &mut info,
            );
            pb::bytes(2, b"TCL", &mut info);
            let mut configure = Vec::new();
            pb::integer(1, 35, &mut configure);
            pb::bytes(2, &info, &mut configure);
            pb::write(&mut stream, 1, &configure)?;
            if index == 1 && matches!(recheck, Recheck::WrongIdentity) {
                no_control(&mut stream)?;
                continue;
            }
            assert!(
                pb::Message::new(&pb::read(&mut stream)?)?
                    .nested(1)?
                    .is_some()
            );
            assert!(stream.conn.peer_certificates().is_some());
            pb::write(&mut stream, 2, &[])?;
            assert!(
                pb::Message::new(&pb::read(&mut stream)?)?
                    .nested(2)?
                    .is_some()
            );
            if index == 1 && matches!(recheck, Recheck::MissingPower) {
                no_control(&mut stream)?;
                continue;
            }
            let mut start = Vec::new();
            if (index == 0 && !power)
                || (index == 1 && matches!(recheck, Recheck::On | Recheck::ProtocolError))
            {
                pb::integer(1, 1, &mut start);
            }
            pb::write(&mut stream, 40, &start)?;
            if index == 0 {
                let bytes = pb::read(&mut stream)?;
                let key = pb::Message::new(&bytes)?.nested(10)?.expect("one off key");
                assert_eq!(key.int(1)?, Some(if power { 224 } else { 26 }));
                assert_eq!(key.int(2)?, Some(3));
                if stall_notification {
                    no_control(&mut stream)?;
                }
                // Lose the notification after accepting the single off key.
            } else {
                if matches!(recheck, Recheck::ProtocolError) {
                    // A protocol error cannot substitute for an off report.
                    pb::write(&mut stream, 3, &[])?;
                }
                no_control(&mut stream)?;
            }
        }
        assert!(listener.accept().is_err(), "no extra recovery connection");
        Ok(())
    });
    Ok((address, pin, worker))
}

fn no_control(stream: &mut StreamOwned<ServerConnection, TcpStream>) -> Result<()> {
    match pb::read(stream) {
        Ok(_) => Err(error(
            "Recovery must not send a power key or another command",
        )),
        Err(_) => Ok(()),
    }
}

fn run(recheck: Recheck, stall_notification: bool, power: bool) -> Result<(Value, bool)> {
    let temp = Directory::new()?;
    let (address, pin, worker) = fixture(recheck, stall_notification, power)?;
    let (cert, key) = temp.certs()?;
    let path = temp.config(
        "tcl.json",
        &json!({"host":"192.0.2.40","model":"Smart TV","connect":address,
            "server_cert_sha256":pin,"client_cert":cert,"client_key":key,
            "timeout_seconds":1,"verify_seconds":1}),
    )?;
    let mut manager = TclManager::open(&path)?;
    let result = manager.apply(power)?;
    worker.join().expect("shutdown fixture")?;
    let state: Value =
        serde_json::from_slice(&std::fs::read(path.with_extension("power.state.json"))?)?;
    Ok((result, !state["attempt"].is_null()))
}

#[test]
fn lost_or_timed_out_shutdown_notification_recovers_without_replaying_key() -> Result<()> {
    for stall in [false, true] {
        let (result, guarded) = run(Recheck::Off, stall, false)?;
        assert_eq!(result["verified"], true);
        assert_eq!(result["command_sent"], true);
        assert_eq!(result["status"]["power"], false);
        assert!(!guarded);
    }
    Ok(())
}

#[test]
fn recheck_requires_matching_identity_and_explicit_off() -> Result<()> {
    for mode in [
        Recheck::On,
        Recheck::WrongIdentity,
        Recheck::MissingPower,
        Recheck::ProtocolError,
    ] {
        let started = Instant::now();
        let (result, guarded) = run(mode, false, false)?;
        assert_eq!(result["verified"], false);
        assert_eq!(result["command_sent"], true);
        let detail = result["error"].as_str().expect("shutdown failure detail");
        match mode {
            Recheck::On => assert!(detail.contains("last confirmed TV power on")),
            Recheck::MissingPower => {
                assert!(detail.contains("no confirmed TV power during recheck"))
            }
            _ => {}
        }
        assert!(guarded);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    Ok(())
}

#[test]
fn lost_wake_notification_recovers_pinned_on_without_replaying() -> Result<()> {
    let (result, guarded) = run(Recheck::On, true, true)?;
    assert_eq!(result["verified"], true);
    assert_eq!(result["command_sent"], true);
    assert_eq!(result["status"]["power"], true);
    assert!(!guarded);
    Ok(())
}
