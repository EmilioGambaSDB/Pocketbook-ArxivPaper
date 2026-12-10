#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use arxiv2pb_net::policy::{AllowlistedUrl, is_global_ip};

#[test]
fn production_allowlist_and_global_ip_reject_ssrf_vectors_review_focus_4() {
    let blocked_urls = [
        "http://arxiv.org/abs/1706.03762",
        "https://evil-arxiv.org.attacker.com/abs/1706.03762",
        "https://127.0.0.1/abs/1706.03762",
        "https://169.254.169.254/latest/meta-data/",
        "https://[::ffff:127.0.0.1]/abs/1706.03762",
        "https://[::1]/abs/1706.03762",
        "https://user:pass@arxiv.org/abs/1706.03762",
        "https://arxiv.org:8443/abs/1706.03762",
        "file:///etc/passwd",
    ];
    for raw in blocked_urls {
        assert!(
            AllowlistedUrl::parse(raw).is_err(),
            "expected AllowlistedUrl::parse to reject {raw:?}"
        );
    }

    let allowed_urls = [
        "https://arxiv.org/html/1706.03762v7",
        "https://export.arxiv.org/api/query?id_list=1706.03762",
        "https://ar5iv.labs.arxiv.org/html/1706.03762",
        "https://ar5iv.org/html/1706.03762",
        "https://api.zotero.org/users/12345/items/top",
    ];
    for raw in allowed_urls {
        assert!(
            AllowlistedUrl::parse(raw).is_ok(),
            "expected AllowlistedUrl::parse to allow {raw:?}"
        );
    }

    let non_global_ips: [IpAddr; 11] = [
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6("fc00::1".parse().unwrap()),
        IpAddr::V6("fe80::1".parse().unwrap()),
        IpAddr::V6("::ffff:169.254.169.254".parse().unwrap()),
    ];
    for ip in non_global_ips {
        assert!(
            !is_global_ip(ip),
            "expected non-global IP {ip} to be rejected"
        );
    }

    assert!(is_global_ip(IpAddr::V4(Ipv4Addr::new(128, 84, 21, 199))));
    assert!(is_global_ip(IpAddr::V6(
        "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
    )));
}

#[cfg(feature = "test-loopback")]
mod loopback_integration {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use arxiv2pb_core::{ArxivId, FigureFetchError, FigureFetcher, HtmlSource};
    use arxiv2pb_net::arxiv::{
        ArxivEndpoints, FetchedPaper, HttpFigureFetcher, fetch_paper_with_endpoints,
    };
    use arxiv2pb_net::mail::{SmtpConfig, send_files_loopback_plaintext_for_test};
    use arxiv2pb_net::policy::{NetError, SafeHttpClient};
    use arxiv2pb_net::zotero::{LibraryType, ZoteroConfig, ZoteroInbox};
    use secrecy::SecretString;

    struct RawHttpReq {
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    fn read_http_request(stream: &mut TcpStream) -> Option<RawHttpReq> {
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        if reader.read_line(&mut first).ok()? == 0 {
            return None;
        }
        let mut parts = first.split_whitespace();
        let method = parts.next()?.to_owned();
        let target = parts.next()?.to_owned();
        let mut headers = Vec::new();
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                let k_low = k.trim().to_ascii_lowercase();
                let v_trim = v.trim().to_owned();
                if k_low == "content-length" {
                    content_len = v_trim.parse().unwrap_or(0);
                }
                headers.push((k_low, v_trim));
            }
        }
        let mut body = vec![0u8; content_len];
        if content_len > 0 {
            reader.read_exact(&mut body).ok()?;
        }
        Some(RawHttpReq {
            method,
            target,
            headers,
            body,
        })
    }

    fn write_http_response(
        stream: &mut TcpStream,
        status: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (k, v) in headers {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }

    fn spawn_http_server<F>(max_requests: usize, handler: F) -> (u16, thread::JoinHandle<()>)
    where
        F: Fn(&RawHttpReq, &mut TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handler = Arc::new(handler);
        let handle = thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if let Some(req) = read_http_request(&mut stream) {
                    handler(&req, &mut stream);
                }
            }
        });
        (port, handle)
    }

    #[test]
    fn loopback_redirect_ssrf_too_many_redirects_byte_cap_and_429_retry() {
        let retry_hits = Arc::new(AtomicUsize::new(0));
        let retry_hits_srv = Arc::clone(&retry_hits);

        // Total expected requests: 1 (ssrf redir) + 6 (hop0..5 -> hop6 exceeds 5) + 1 (oversize) + 2 (429 then 200) = 10
        let (port, handle) = spawn_http_server(10, move |req, stream| match req.target.as_str() {
            "/ssrf-redirect" => {
                write_http_response(
                    stream,
                    "302 Found",
                    &[("Location", "http://169.254.169.254/latest/meta-data/")],
                    b"",
                );
            }
            path if path.starts_with("/hop") => {
                let n: usize = path["/hop".len()..].parse().unwrap_or(0);
                let next = format!("/hop{}", n + 1);
                write_http_response(stream, "302 Found", &[("Location", &next)], b"");
            }
            "/oversize" => {
                let payload = vec![b'A'; 4096];
                write_http_response(
                    stream,
                    "200 OK",
                    &[("Content-Type", "text/plain")],
                    &payload,
                );
            }
            "/flaky429" => {
                let prev = retry_hits_srv.fetch_add(1, Ordering::SeqCst);
                if prev == 0 {
                    write_http_response(
                        stream,
                        "429 Too Many Requests",
                        &[("Retry-After", "0")],
                        b"slow down",
                    );
                } else {
                    write_http_response(
                        stream,
                        "200 OK",
                        &[("Content-Type", "text/plain")],
                        b"ok!",
                    );
                }
            }
            _ => write_http_response(stream, "404 Not Found", &[], b"not found"),
        });

        let client = SafeHttpClient::new_loopback_for_test(port);

        // 1. Redirect to cloud metadata IP MUST be blocked at hop 1 before connecting.
        let ssrf_url = client
            .parse_url(&format!("http://127.0.0.1:{port}/ssrf-redirect"))
            .unwrap();
        let err = client.get_bounded(&ssrf_url, &[], 1024).unwrap_err();
        assert!(
            matches!(err, NetError::Policy(_)),
            "expected Policy error on SSRF redirect, got {err:?}"
        );

        // 2. Redirect chain > 5 hops MUST fail with TooManyRedirects.
        let hop_url = client
            .parse_url(&format!("http://127.0.0.1:{port}/hop0"))
            .unwrap();
        let err = client.get_bounded(&hop_url, &[], 1024).unwrap_err();
        assert!(
            matches!(err, NetError::TooManyRedirects),
            "expected TooManyRedirects, got {err:?}"
        );

        // 3. Body exceeding max_bytes MUST fail with ResponseTooLarge.
        let big_url = client
            .parse_url(&format!("http://127.0.0.1:{port}/oversize"))
            .unwrap();
        let err = client.get_bounded(&big_url, &[], 1024).unwrap_err();
        assert!(
            matches!(err, NetError::ResponseTooLarge { limit: 1024 }),
            "expected ResponseTooLarge, got {err:?}"
        );

        // 4. 429 once then 200 MUST succeed on retry.
        let flaky_url = client
            .parse_url(&format!("http://127.0.0.1:{port}/flaky429"))
            .unwrap();
        let resp = client.get_bounded(&flaky_url, &[], 1024).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"ok!");
        assert_eq!(retry_hits.load(Ordering::SeqCst), 2);

        handle.join().unwrap();
    }

    #[test]
    fn loopback_arxiv_atom_ar5iv_version_strip_pdf_fallback_and_figure_pool() {
        let atom_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom">
  <entry>
    <title>  Test Paper Title  </title>
    <summary>  Compact abstract text.  </summary>
    <published>2024-01-15T12:00:00Z</published>
    <author><name>Łukasz Kaiser</name></author>
    <arxiv:primary_category term="cs.CL"/>
  </entry>
</feed>"#;
        let fake_html = format!(
            "<!DOCTYPE html><html><body><article class=\"ltx_document\">{}</article></body></html>",
            "word ".repeat(400)
        );

        // Expect:
        // Run 1 (ar5iv strip-version): /api/query + /html/2401.12345v2 (404) + /ar5iv/html/2401.12345 (200)
        // Run 2 (pdf fallback):        /api/query + /html/2402.00001 (404) + /ar5iv/html/2402.00001 (404) + /pdf/2402.00001 (200)
        // Run 3 (figure fetcher):      /fig/a.png (200)
        let (port, handle) = spawn_http_server(8, move |req, stream| {
            if req.target.starts_with("/api/query") {
                write_http_response(
                    stream,
                    "200 OK",
                    &[("Content-Type", "application/atom+xml")],
                    atom_xml.as_bytes(),
                );
            } else if req.target == "/ar5iv/html/2401.12345" {
                write_http_response(
                    stream,
                    "200 OK",
                    &[("Content-Type", "text/html; charset=utf-8")],
                    fake_html.as_bytes(),
                );
            } else if req.target == "/pdf/2402.00001" {
                write_http_response(
                    stream,
                    "200 OK",
                    &[("Content-Type", "application/pdf")],
                    b"%PDF-1.7\nbody",
                );
            } else if req.target == "/fig/a.png" {
                write_http_response(
                    stream,
                    "200 OK",
                    &[("Content-Type", "image/png")],
                    b"PNGDATA",
                );
            } else {
                write_http_response(stream, "404 Not Found", &[], b"nope");
            }
        });

        let client = SafeHttpClient::new_loopback_for_test(port);
        let endpoints = ArxivEndpoints::loopback_for_test(&format!("http://127.0.0.1:{port}"));

        // 1. Versioned ID falls back to ar5iv with version STRIPPED (`2401.12345`, NOT `2401.12345v2`).
        let id_v2 = ArxivId::parse("2401.12345v2").unwrap();
        let (meta, paper) = fetch_paper_with_endpoints(&client, &endpoints, &id_v2, false).unwrap();
        assert_eq!(meta.title, "Test Paper Title");
        assert_eq!(meta.authors, vec!["Łukasz Kaiser"]);
        assert_eq!(meta.published.as_deref(), Some("2024-01-15"));
        assert_eq!(meta.primary_category.as_deref(), Some("cs.CL"));
        assert!(matches!(
            paper,
            FetchedPaper::Html {
                source: HtmlSource::Ar5iv,
                ..
            }
        ));

        // 2. Missing HTML falls back to PDF when allow_pdf = true.
        let id_pdf = ArxivId::parse("2402.00001").unwrap();
        let (_, pdf_paper) =
            fetch_paper_with_endpoints(&client, &endpoints, &id_pdf, true).unwrap();
        assert!(matches!(pdf_paper, FetchedPaper::Pdf { ref bytes } if bytes.starts_with(b"%PDF")));

        // 3. HttpFigureFetcher fetches allowlisted loopback URL and blocks non-allowlisted host.
        let fetcher = HttpFigureFetcher::new(&client);
        let urls = vec![
            format!("http://127.0.0.1:{port}/fig/a.png"),
            "https://evil.example/leak.png".to_owned(),
        ];
        let mut results: Vec<Option<Result<Vec<u8>, FigureFetchError>>> = vec![None, None];
        fetcher.fetch_streaming(&urls, &mut |idx, res| {
            results[idx] = Some(res);
        });
        assert_eq!(results[0].as_ref().unwrap().as_ref().unwrap(), b"PNGDATA");
        assert!(matches!(
            results[1].as_ref().unwrap(),
            Err(FigureFetchError::BlockedHost(_))
        ));

        handle.join().unwrap();
    }

    fn handle_zotero_request(
        req: &RawHttpReq,
        stream: &mut TcpStream,
        ok_cnt: &AtomicUsize,
        fail_cnt: &AtomicUsize,
    ) {
        let has_key = req
            .headers
            .iter()
            .any(|(k, v)| k == "zotero-api-key" && v == "super-secret-zotero-key");
        if !has_key {
            write_http_response(stream, "403 Forbidden", &[], b"missing key");
            return;
        }
        assert!(
            !req.target.contains("/../"),
            "unencoded path traversal in Zotero request: {}",
            req.target
        );

        if req.method == "GET" && req.target.contains("format=keys") {
            write_http_response(stream, "200 OK", &[("Total-Results", "3")], b"K1\n");
        } else if req.method == "GET" && req.target.contains("start=0") {
            let page1 = r#"[
              {"key":"ITEM1","version":1,"data":{"title":"Mamba","extra":"arXiv:2312.00752","tags":[{"tag":"to-pocketbook"}]}},
              {"key":"ITEM2","version":1,"data":{"title":"Already Done","url":"https://arxiv.org/abs/1706.03762","tags":[{"tag":"to-pocketbook"},{"tag":"sent-to-pocketbook"}]}}
            ]"#;
            write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/json"), ("Total-Results", "3")],
                page1.as_bytes(),
            );
        } else if req.method == "GET" && req.target.contains("start=2") {
            let page2 = r#"[
              {"key":"ITEM3","version":5,"data":{"title":"Non-arXiv Book","url":"https://example.org/book","tags":[{"tag":"to-pocketbook"}]}}
            ]"#;
            write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/json"), ("Total-Results", "3")],
                page2.as_bytes(),
            );
        } else if req.method == "PATCH" && req.target.ends_with("/items/ITEM1") {
            let body_str = String::from_utf8_lossy(&req.body);
            assert!(
                body_str.contains("\"sent-to-pocketbook\"")
                    && !body_str.contains("\"to-pocketbook\""),
                "unexpected Zotero PATCH body: {body_str}"
            );
            let n = ok_cnt.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                write_http_response(stream, "412 Precondition Failed", &[], b"conflict");
            } else {
                write_http_response(stream, "204 No Content", &[], b"");
            }
        } else if req.method == "GET" && req.target.ends_with("/items/ITEM1") {
            let fresh = r#"{"key":"ITEM1","version":2,"data":{"title":"Mamba","tags":[{"tag":"to-pocketbook"}]}}"#;
            write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/json")],
                fresh.as_bytes(),
            );
        } else if req.method == "PATCH" && req.target.ends_with("/items/ITEM3") {
            fail_cnt.fetch_add(1, Ordering::SeqCst);
            write_http_response(stream, "412 Precondition Failed", &[], b"always conflict");
        } else if req.method == "GET" && req.target.ends_with("/items/ITEM3") {
            let fresh = r#"{"key":"ITEM3","version":6,"data":{"title":"Non-arXiv Book","tags":[{"tag":"to-pocketbook"}]}}"#;
            write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/json")],
                fresh.as_bytes(),
            );
        } else {
            write_http_response(stream, "404 Not Found", &[], b"not found");
        }
    }

    #[test]
    fn loopback_zotero_pagination_percent_encoding_and_412_retry_cap_review_focus_5() {
        let patch_attempts_ok = Arc::new(AtomicUsize::new(0));
        let patch_attempts_fail = Arc::new(AtomicUsize::new(0));
        let ok_cnt = Arc::clone(&patch_attempts_ok);
        let fail_cnt = Arc::clone(&patch_attempts_fail);

        // Requests:
        // 1: pending_count (limit=1)
        // 2-3: pending page 1 (start=0) & page 2 (start=2)
        // 4-6: mark item_ok (PATCH 412 -> GET v2 -> PATCH 204)
        // 7-11: mark item_stuck (PATCH 412 -> GET v2 -> PATCH 412 -> GET v3 -> PATCH 412 => ConflictRetriesExceeded!)
        let (port, handle) = spawn_http_server(11, move |req, stream| {
            handle_zotero_request(req, stream, &ok_cnt, &fail_cnt);
        });

        let cfg = ZoteroConfig {
            api_key: SecretString::from("super-secret-zotero-key".to_owned()),
            library_type: LibraryType::Users,
            library_id: "42".to_owned(),
            inbox_tag: "to-pocketbook".to_owned(),
            done_tag: "sent-to-pocketbook".to_owned(),
            failed_tag: "pocketbook-failed".to_owned(),
            collection: Some("col/../evil".to_owned()),
            api_base: format!("http://127.0.0.1:{port}"),
        };
        // SecretString MUST redact api_key in Debug output.
        let dbg_str = format!("{cfg:?}");
        assert!(!dbg_str.contains("super-secret-zotero-key"));

        let client = SafeHttpClient::new_loopback_for_test(port);
        let inbox = ZoteroInbox::new(&client, cfg);

        assert_eq!(inbox.pending_count().unwrap(), 3);
        let mut items = inbox.pending().unwrap();
        assert_eq!(
            items.len(),
            2,
            "ITEM2 already has done_tag and must be skipped"
        );
        assert_eq!(items[0].key, "ITEM1");
        assert_eq!(
            items[0].arxiv_id.as_ref().map(ArxivId::as_str),
            Some("2312.00752")
        );
        assert_eq!(items[1].key, "ITEM3");
        assert!(items[1].arxiv_id.is_none());

        // Single 412 conflict recovers after 1 retry.
        inbox.mark(&mut items[0], true).unwrap();
        assert_eq!(patch_attempts_ok.load(Ordering::SeqCst), 2);

        // Persistent 412 conflict fails cleanly after 2 retries (3 PATCH attempts total).
        let err = inbox.mark(&mut items[1], false).unwrap_err();
        assert!(
            matches!(err, NetError::ConflictRetriesExceeded { .. }),
            "expected ConflictRetriesExceeded, got {err:?}"
        );
        assert_eq!(patch_attempts_fail.load(Ordering::SeqCst), 3);

        handle.join().unwrap();
    }

    #[test]
    fn loopback_smtp_mime_framing_and_attachment_guards() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(std::sync::Mutex::new(String::new()));
        let recv_srv = Arc::clone(&received);

        let srv = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"220 localhost ESMTP ready\r\n");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut in_data = false;
            let mut log = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                log.push_str(&line);
                if in_data {
                    if line == ".\r\n" {
                        in_data = false;
                        let _ = stream.write_all(b"250 OK queued\r\n");
                    }
                    continue;
                }
                let upper = line.to_ascii_uppercase();
                if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                    let _ = stream.write_all(b"250-localhost\r\n250 SIZE 25000000\r\n");
                } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                    let _ = stream.write_all(b"250 OK\r\n");
                } else if upper.starts_with("DATA") {
                    in_data = true;
                    let _ = stream.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n");
                } else if upper.starts_with("QUIT") {
                    let _ = stream.write_all(b"221 Bye\r\n");
                    break;
                } else {
                    let _ = stream.write_all(b"250 OK\r\n");
                }
            }
            *recv_srv.lock().unwrap() = log;
        });

        let cfg = SmtpConfig {
            host: "127.0.0.1".to_owned(),
            port,
            username: "sender@example.com".to_owned(),
            password: SecretString::from("super-secret-smtp-pass".to_owned()),
            sender: "sender@example.com".to_owned(),
            recipient: "reader@pbsync.com".to_owned(),
        };
        assert!(!format!("{cfg:?}").contains("super-secret-smtp-pass"));

        let tmp = std::env::temp_dir().join("arxiv2pb_smtp_test");
        let _ = std::fs::create_dir_all(&tmp);

        // 1. Directory path MUST be rejected.
        assert!(matches!(
            send_files_loopback_plaintext_for_test(std::slice::from_ref(&tmp), &cfg),
            Err(NetError::InvalidAttachment(_))
        ));

        // 2. File > 20 MiB MUST be rejected before opening socket.
        let big_file = tmp.join("too_big.epub");
        {
            let f = std::fs::File::create(&big_file).unwrap();
            f.set_len(20 * 1024 * 1024 + 1).unwrap();
        }
        assert!(matches!(
            send_files_loopback_plaintext_for_test(std::slice::from_ref(&big_file), &cfg),
            Err(NetError::AttachmentTooLarge { .. })
        ));
        let _ = std::fs::remove_file(&big_file);

        // 3. Valid EPUB sends cleanly over real loopback SMTP.
        let epub_file = tmp.join("Vaswani 2017 - Attention.epub");
        std::fs::write(&epub_file, b"PK\x03\x04fake-epub-bytes").unwrap();
        send_files_loopback_plaintext_for_test(std::slice::from_ref(&epub_file), &cfg).unwrap();
        let _ = std::fs::remove_file(&epub_file);

        srv.join().unwrap();
        let transcript = received.lock().unwrap().clone();
        assert!(transcript.contains("MAIL FROM:<sender@example.com>"));
        assert!(transcript.contains("RCPT TO:<reader@pbsync.com>"));
        assert!(transcript.contains("application/epub+zip"));
        assert!(transcript.contains("Vaswani 2017 - Attention.epub"));
    }
}
