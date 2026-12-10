//! The one place Papyrus creates an HTTP client (REQ-PAP-080 / DET-PAP-050, issue #1760).
//!
//! `reqwest` is shared with crates that switch on its `http2` feature, and Cargo
//! unifies features. A client built directly would therefore negotiate HTTP/2 in
//! the shipped application and HTTP/1.1 in a build without native inference.
//! Every client starts here and speaks HTTP/1.1, as before `reqwest` 0.13.
//! Certificates are verified by the operating system's verifier.

/// The builder every Papyrus HTTP client starts from: HTTP/1.1 only, with the
/// process-default `aws-lc-rs` post-quantum (`X25519MLKEM768`) TLS provider installed.
pub fn builder() -> reqwest::ClientBuilder {
    papyrus_companion::transport::install_default_crypto_provider();
    reqwest::Client::builder().http1_only()
}

/// A client with the defaults of [`builder`].
pub fn client() -> reqwest::Client {
    builder().build().expect("default HTTP client")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    const X25519_MLKEM768_GROUP: u16 = 0x11ec;
    const X25519_MLKEM768_KEY_SHARE_LEN: u16 = 1216;
    const EXT_SUPPORTED_GROUPS: u16 = 0x000a;
    const EXT_KEY_SHARE: u16 = 0x0033;

    #[derive(Debug, PartialEq, Eq)]
    struct ClientHelloPqc {
        supported_groups: Vec<u16>,
        key_shares: Vec<(u16, u16)>,
    }

    fn read_u16(buf: &[u8], offset: &mut usize) -> Result<u16, &'static str> {
        let slice = buf
            .get(*offset..*offset + 2)
            .ok_or("unexpected EOF reading u16")?;
        *offset += 2;
        Ok(u16::from_be_bytes([slice[0], slice[1]]))
    }

    fn skip(buf: &[u8], offset: &mut usize, len: usize) -> Result<(), &'static str> {
        if *offset + len > buf.len() {
            return Err("unexpected EOF skipping bytes");
        }
        *offset += len;
        Ok(())
    }

    fn parse_client_hello_pqc(handshake_payload: &[u8]) -> Result<ClientHelloPqc, &'static str> {
        if handshake_payload.len() < 4 || handshake_payload[0] != 0x01 {
            return Err("not a TLS ClientHello handshake message");
        }
        let msg_len = u32::from_be_bytes([
            0,
            handshake_payload[1],
            handshake_payload[2],
            handshake_payload[3],
        ]) as usize;
        let body = handshake_payload
            .get(4..4 + msg_len)
            .ok_or("truncated ClientHello body")?;
        let mut cursor = 0usize;
        // legacy_version (2) + random (32)
        skip(body, &mut cursor, 34)?;
        let session_id_len = *body.get(cursor).ok_or("missing session_id len")? as usize;
        cursor += 1;
        skip(body, &mut cursor, session_id_len)?;
        let cipher_suites_len = read_u16(body, &mut cursor)? as usize;
        skip(body, &mut cursor, cipher_suites_len)?;
        let compression_len = *body.get(cursor).ok_or("missing compression len")? as usize;
        cursor += 1;
        skip(body, &mut cursor, compression_len)?;
        let exts_len = read_u16(body, &mut cursor)? as usize;
        let exts_end = cursor + exts_len;
        let exts = body.get(cursor..exts_end).ok_or("truncated extensions")?;

        let mut supported_groups = Vec::new();
        let mut key_shares = Vec::new();
        let mut ext_cursor = 0usize;
        while ext_cursor < exts.len() {
            let ext_type = read_u16(exts, &mut ext_cursor)?;
            let ext_len = read_u16(exts, &mut ext_cursor)? as usize;
            let ext_data = exts
                .get(ext_cursor..ext_cursor + ext_len)
                .ok_or("truncated extension data")?;
            ext_cursor += ext_len;

            if ext_type == EXT_SUPPORTED_GROUPS {
                let mut g_cursor = 0usize;
                let list_len = read_u16(ext_data, &mut g_cursor)? as usize;
                let list_end = g_cursor + list_len;
                while g_cursor < list_end {
                    supported_groups.push(read_u16(ext_data, &mut g_cursor)?);
                }
            } else if ext_type == EXT_KEY_SHARE {
                let mut k_cursor = 0usize;
                let shares_len = read_u16(ext_data, &mut k_cursor)? as usize;
                let shares_end = k_cursor + shares_len;
                while k_cursor < shares_end {
                    let group = read_u16(ext_data, &mut k_cursor)?;
                    let share_len = read_u16(ext_data, &mut k_cursor)?;
                    skip(ext_data, &mut k_cursor, share_len as usize)?;
                    key_shares.push((group, share_len));
                }
            }
        }

        Ok(ClientHelloPqc {
            supported_groups,
            key_shares,
        })
    }

    fn parse_client_hello_records(records: &[u8]) -> Result<ClientHelloPqc, &'static str> {
        let mut pos = 0usize;
        let mut handshake = Vec::new();
        while pos < records.len() {
            let header = records
                .get(pos..pos + 5)
                .ok_or("truncated TLS record header")?;
            if header[0] != 0x16 {
                return Err("expected Handshake TLS record (0x16)");
            }
            let rec_len = u16::from_be_bytes([header[3], header[4]]) as usize;
            let payload = records
                .get(pos + 5..pos + 5 + rec_len)
                .ok_or("truncated TLS record payload")?;
            handshake.extend_from_slice(payload);
            pos += 5 + rec_len;
            if handshake.len() >= 4 {
                let msg_len =
                    u32::from_be_bytes([0, handshake[1], handshake[2], handshake[3]]) as usize;
                if handshake.len() >= 4 + msg_len {
                    break;
                }
            }
        }
        parse_client_hello_pqc(&handshake)
    }

    fn offers_x25519mlkem768(hello: &ClientHelloPqc) -> bool {
        hello.supported_groups.first() == Some(&X25519_MLKEM768_GROUP)
            && hello.key_shares.first()
                == Some(&(X25519_MLKEM768_GROUP, X25519_MLKEM768_KEY_SHARE_LEN))
    }

    async fn read_complete_client_hello_records(
        mut stream: tokio::net::TcpStream,
    ) -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 2048];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            // Parse available TLS record lengths to stop as soon as one full ClientHello arrives.
            let mut pos = 0usize;
            let mut handshake_len = 0usize;
            let mut target_len: Option<usize> = None;
            while pos + 5 <= buf.len() {
                let rec_len = u16::from_be_bytes([buf[pos + 3], buf[pos + 4]]) as usize;
                if pos + 5 + rec_len > buf.len() {
                    break;
                }
                if target_len.is_none() && rec_len >= 4 {
                    let msg_len =
                        u32::from_be_bytes([0, buf[pos + 6], buf[pos + 7], buf[pos + 8]]) as usize;
                    target_len = Some(4 + msg_len);
                }
                handshake_len += rec_len;
                pos += 5 + rec_len;
                if let Some(need) = target_len {
                    if handshake_len >= need {
                        return Ok(buf);
                    }
                }
            }
        }
        Ok(buf)
    }

    #[tokio::test]
    async fn it_pap_413_http_client_offers_x25519mlkem768_client_hello() {
        // CONFORMANCE: REQ-PAP-080 / IT-PAP-413
        // COUNTEREXAMPLE: A classical-only X25519 ClientHello (0x001d, 32-byte key share) lacks
        // X25519MLKEM768 (0x11ec, 1216-byte key share) as first supported_groups/key_share entry.
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener local_addr");

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept loopback TLS");
            read_complete_client_hello_records(stream)
                .await
                .expect("read loopback ClientHello")
        });

        let url = format!("https://127.0.0.1:{}/", addr.port());
        let client_fut = crate::http_client::client().get(&url).send();
        let (server_res, _client_res) = tokio::join!(server_task, client_fut);
        let raw_records = server_res.expect("join loopback capture task");
        let live_hello =
            parse_client_hello_records(&raw_records).expect("parse live reqwest ClientHello");

        assert_eq!(
            live_hello.supported_groups.first().copied(),
            Some(X25519_MLKEM768_GROUP),
            "reqwest ClientHello must prefer X25519MLKEM768 (0x11ec) first: {:?}",
            live_hello.supported_groups
        );
        assert_eq!(
            live_hello.key_shares.first().copied(),
            Some((X25519_MLKEM768_GROUP, X25519_MLKEM768_KEY_SHARE_LEN)),
            "reqwest ClientHello must lead key_share with (0x11ec, 1216): {:?}",
            live_hello.key_shares
        );
        assert!(offers_x25519mlkem768(&live_hello));

        // Counterexample: classical-only X25519 provider without X25519MLKEM768 must fail check.
        let mut classical = rustls::crypto::aws_lc_rs::default_provider();
        classical.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
        let classical_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(classical))
            .with_safe_default_protocol_versions()
            .expect("TLS 1.3 protocol versions")
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
        let mut classical_conn = rustls::ClientConnection::new(
            Arc::new(classical_cfg),
            "store.papyrusapp.net".try_into().expect("server name"),
        )
        .expect("classical ClientConnection");
        let mut classical_bytes = Vec::new();
        classical_conn
            .write_tls(&mut classical_bytes)
            .expect("emit classical ClientHello");
        let classical_hello =
            parse_client_hello_records(&classical_bytes).expect("parse classical ClientHello");
        assert_eq!(classical_hello.supported_groups, vec![0x001d]);
        assert_eq!(classical_hello.key_shares, vec![(0x001d, 32)]);
        assert!(!offers_x25519mlkem768(&classical_hello));
    }
}
