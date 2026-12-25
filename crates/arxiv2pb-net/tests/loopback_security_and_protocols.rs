#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::{IpAddr, Ipv4Addr};

use arxiv2pb_net::policy::{AllowlistedUrl, PublicHttpsUrl, is_global_ip};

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
}

#[test]
fn public_https_url_allows_cdns_and_rejects_ssrf_and_zotero() {
    let allowed = [
        "https://alphaxiv.org/assets/cover.png",
        "https://thumbnails.assets.alphaxiv.org/paper/2401.00001.png",
        "https://api.alphaxiv.org/v1/image.png",
        "https://cdn.example.com/a.png",
        "https://cdn.example.com:443/a.png#frag",
    ];
    for raw in allowed {
        assert!(
            PublicHttpsUrl::parse(raw).is_ok(),
            "expected PublicHttpsUrl::parse to allow {raw:?}"
        );
    }

    let blocked = [
        "http://cdn.example.com/a.png",
        "https://127.0.0.1/a.png",
        "https://[::1]/a.png",
        "https://user:pass@cdn.example.com/a.png",
        "https://cdn.example.com:8443/a.png",
        "https://api.zotero.org/users/1",
        "https://sub.api.zotero.org/users/1",
        "https://api.zotero.org./users/1",
        "https://localhost/a.png",
        "https://printer.local/a.png",
        "https://metadata.internal/a.png",
    ];
    for raw in blocked {
        assert!(
            PublicHttpsUrl::parse(raw).is_err(),
            "expected PublicHttpsUrl::parse to reject {raw:?}"
        );
    }
}

#[test]
fn global_ip_rejects_v4_and_v6_special_ranges() {
    let non_global_ips = [
        "0.0.0.0",
        "10.0.0.1",
        "100.64.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.88.99.1",
        "192.168.1.1",
        "::1",
        "::127.0.0.1",
        "::ffff:0:0:127.0.0.1",
        "::ffff:169.254.169.254",
        "64:ff9b::169.254.169.254",
        "64:ff9b:1::1",
        "100::1",
        "2001::1",
        "2001:2::1",
        "2001:10::1",
        "2001:20::1",
        "2001:db8::1",
        "2002:7f00:1::",
        "3fff::1",
        "5f00::1",
        "fc00::1",
        "fe80::1",
    ];
    for raw in non_global_ips {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(!is_global_ip(ip), "expected non-global IP {ip} rejected");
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
        ArxivEndpoints, FetchedPaper, HttpFigureFetcher, PublicImageFetcher,
        fetch_paper_with_endpoints,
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

    fn handle_redirect_security_req(
        req: &RawHttpReq,
        stream: &mut TcpStream,
        retry_hits: &AtomicUsize,
    ) {
        match req.target.as_str() {
            "/ssrf-redirect" => write_http_response(
                stream,
                "302 Found",
                &[("Location", "http://169.254.169.254/latest/meta-data/")],
                b"",
            ),
            path if path.starts_with("/hop") => {
                let n: usize = path["/hop".len()..].parse().unwrap_or(0);
                write_http_response(
                    stream,
                    "302 Found",
                    &[("Location", &format!("/hop{}", n + 1))],
                    b"",
                );
            }
            "/oversize" => write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "text/plain")],
                &vec![b'A'; 4096],
            ),
            "/flaky429" if retry_hits.fetch_add(1, Ordering::SeqCst) == 0 => write_http_response(
                stream,
                "429 Too Many Requests",
                &[("Retry-After", "0")],
                b"slow down",
            ),
            "/flaky429" => {
                write_http_response(stream, "200 OK", &[("Content-Type", "text/plain")], b"ok!");
            }
            _ => write_http_response(stream, "404 Not Found", &[], b"not found"),
        }
    }

    #[test]
    fn loopback_redirect_ssrf_too_many_redirects_byte_cap_and_429_retry() {
        let retry_hits = Arc::new(AtomicUsize::new(0));
        let retry_hits_srv = Arc::clone(&retry_hits);

        // 1 (ssrf redir) + 6 (hop0..5 -> hop6 exceeds 5) + 1 (oversize) + 2 (429 then 200) = 10
        let (port, handle) = spawn_http_server(10, move |req, stream| {
            handle_redirect_security_req(req, stream, &retry_hits_srv);
        });

        let client = SafeHttpClient::new_loopback_for_test(port);
        let url = |path: &str| {
            client
                .parse_url(&format!("http://127.0.0.1:{port}{path}"))
                .unwrap()
        };

        let err = client
            .get_bounded(&url("/ssrf-redirect"), &[], 1024)
            .unwrap_err();
        assert!(matches!(err, NetError::Policy(_)), "got {err:?}");

        let err = client.get_bounded(&url("/hop0"), &[], 1024).unwrap_err();
        assert!(matches!(err, NetError::TooManyRedirects), "got {err:?}");

        let err = client
            .get_bounded(&url("/oversize"), &[], 1024)
            .unwrap_err();
        assert!(
            matches!(err, NetError::ResponseTooLarge { limit: 1024 }),
            "got {err:?}"
        );

        let resp = client.get_bounded(&url("/flaky429"), &[], 1024).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"ok!");
        assert_eq!(retry_hits.load(Ordering::SeqCst), 2);
        handle.join().unwrap();
    }

    fn handle_arxiv_loopback_req(req: &RawHttpReq, stream: &mut TcpStream) {
        const ATOM_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom">
  <entry>
    <title>  Test Paper Title  </title>
    <summary>  Compact abstract text.  </summary>
    <published>2024-01-15T12:00:00Z</published>
    <author><name>Łukasz Kaiser</name></author>
    <arxiv:primary_category term="cs.CL"/>
  </entry>
</feed>"#;
        if req.target.starts_with("/api/query") {
            write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/atom+xml")],
                ATOM_XML.as_bytes(),
            );
        } else if req.target == "/ar5iv/html/2401.12345" {
            let fake_html = format!(
                "<!DOCTYPE html><html><body><article class=\"ltx_document\">{}</article></body></html>",
                "word ".repeat(400)
            );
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
    }

    #[test]
    fn loopback_arxiv_atom_ar5iv_version_strip_pdf_fallback_and_figure_pool() {
        let (port, handle) = spawn_http_server(8, handle_arxiv_loopback_req);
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

    fn handle_public_image_req(req: &RawHttpReq, stream: &mut TcpStream) {
        match req.target.as_str() {
            "/img.png" => write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "image/png")],
                b"PNGIMG",
            ),
            "/page.html" => write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "text/html; charset=utf-8")],
                b"<html>nope</html>",
            ),
            "/data.json" => write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/json")],
                b"{}",
            ),
            "/page.xhtml" => write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/xhtml+xml")],
                b"<html/>",
            ),
            "/redir-bad" => write_http_response(
                stream,
                "302 Found",
                &[("Location", "http://169.254.169.254/latest/meta-data/")],
                b"",
            ),
            _ => write_http_response(stream, "404 Not Found", &[], b"nope"),
        }
    }

    #[test]
    fn loopback_public_image_fetcher_downloads_image_and_rejects_non_image() {
        let (port, handle) = spawn_http_server(5, handle_public_image_req);
        let client = SafeHttpClient::new_loopback_for_test(port);
        let fetcher = PublicImageFetcher::new(&client);
        let urls = vec![
            format!("http://127.0.0.1:{port}/img.png"),
            format!("http://127.0.0.1:{port}/page.html"),
            format!("http://127.0.0.1:{port}/data.json"),
            format!("http://127.0.0.1:{port}/page.xhtml"),
            format!("http://127.0.0.1:{port}/redir-bad"),
            "https://api.zotero.org/users/1/items".to_owned(),
        ];
        let mut results: Vec<Option<Result<Vec<u8>, FigureFetchError>>> =
            (0..urls.len()).map(|_| None).collect();
        fetcher.fetch_streaming(&urls, &mut |idx, res| {
            results[idx] = Some(res);
        });
        assert_eq!(results[0].as_ref().unwrap().as_ref().unwrap(), b"PNGIMG");
        for idx in [1usize, 2, 3] {
            assert!(
                matches!(
                    results[idx].as_ref().unwrap(),
                    Err(FigureFetchError::Failed(msg)) if msg.contains("content-type")
                ),
                "index {idx} got {:?}",
                results[idx]
            );
        }
        assert!(matches!(
            results[4].as_ref().unwrap(),
            Err(FigureFetchError::BlockedHost(_))
        ));
        assert!(matches!(
            results[5].as_ref().unwrap(),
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
        if req.method == "PATCH" {
            handle_zotero_patch(req, stream, ok_cnt, fail_cnt);
        } else {
            handle_zotero_get(req, stream);
        }
    }

    fn handle_zotero_get(req: &RawHttpReq, stream: &mut TcpStream) {
        const PAGE1: &str = r#"[
          {"key":"ITEM1","version":1,"data":{"title":"Mamba","extra":"arXiv:2312.00752","tags":[{"tag":"to-pocketbook"}]}},
          {"key":"ITEM2","version":1,"data":{"title":"Already Done","url":"https://arxiv.org/abs/1706.03762","tags":[{"tag":"to-pocketbook"},{"tag":"sent-to-pocketbook"}]}}
        ]"#;
        const PAGE2: &str = r#"[{"key":"ITEM3","version":5,"data":{"title":"Non-arXiv Book","url":"https://example.org/book","tags":[{"tag":"to-pocketbook"}]}}]"#;
        const ITEM1: &str = r#"{"key":"ITEM1","version":2,"data":{"title":"Mamba","tags":[{"tag":"to-pocketbook"}]}}"#;
        const ITEM3: &str = r#"{"key":"ITEM3","version":6,"data":{"title":"Non-arXiv Book","tags":[{"tag":"to-pocketbook"}]}}"#;

        let json_hdrs = &[("Content-Type", "application/json")];
        let paged_hdrs = &[("Content-Type", "application/json"), ("Total-Results", "3")];
        if req.target.contains("format=keys") {
            assert!(
                req.target.contains("itemType=-attachment%20%7C%7C%20note")
                    && req.target.contains("tag=-sent-to-pocketbook")
                    && req.target.contains("tag=-pocketbook-failed"),
                "missing negative filters in Zotero query: {}",
                req.target
            );
            write_http_response(stream, "200 OK", &[("Total-Results", "2")], b"ITEM1\n");
        } else if req.target.contains("start=0") {
            write_http_response(stream, "200 OK", paged_hdrs, PAGE1.as_bytes());
        } else if req.target.contains("start=2") {
            write_http_response(stream, "200 OK", paged_hdrs, PAGE2.as_bytes());
        } else if req.target.ends_with("/items/ITEM1") {
            write_http_response(stream, "200 OK", json_hdrs, ITEM1.as_bytes());
        } else if req.target.ends_with("/items/ITEM3") {
            write_http_response(stream, "200 OK", json_hdrs, ITEM3.as_bytes());
        } else {
            write_http_response(stream, "404 Not Found", &[], b"not found");
        }
    }

    fn handle_zotero_patch(
        req: &RawHttpReq,
        stream: &mut TcpStream,
        ok_cnt: &AtomicUsize,
        fail_cnt: &AtomicUsize,
    ) {
        let ver_hdr = req
            .headers
            .iter()
            .find(|(k, _)| k == "if-unmodified-since-version")
            .map(|(_, v)| v.as_str());
        if req.target.ends_with("/items/ITEM1") {
            let body = String::from_utf8_lossy(&req.body);
            assert!(
                body.contains("\"sent-to-pocketbook\"") && !body.contains("\"to-pocketbook\""),
                "unexpected Zotero PATCH body: {body}"
            );
            if ok_cnt.fetch_add(1, Ordering::SeqCst) == 0 {
                assert_eq!(ver_hdr, Some("1"));
                write_http_response(stream, "412 Precondition Failed", &[], b"conflict");
            } else {
                assert_eq!(ver_hdr, Some("2"));
                write_http_response(
                    stream,
                    "204 No Content",
                    &[("Last-Modified-Version", "3")],
                    b"",
                );
            }
        } else if req.target.ends_with("/items/ITEM3") {
            fail_cnt.fetch_add(1, Ordering::SeqCst);
            write_http_response(stream, "412 Precondition Failed", &[], b"always conflict");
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
        assert!(!format!("{cfg:?}").contains("super-secret-zotero-key"));

        let client = SafeHttpClient::new_loopback_for_test(port);
        let inbox = ZoteroInbox::new(&client, cfg);

        assert_eq!(inbox.pending_count().unwrap(), 2);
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

        inbox.mark(&mut items[0], true).unwrap();
        assert_eq!(patch_attempts_ok.load(Ordering::SeqCst), 2);
        assert_eq!(items[0].version, 3);

        let err = inbox.mark(&mut items[1], false).unwrap_err();
        assert!(
            matches!(err, NetError::ConflictRetriesExceeded { .. }),
            "got {err:?}"
        );
        assert_eq!(patch_attempts_fail.load(Ordering::SeqCst), 3);
        handle.join().unwrap();
    }

    #[test]
    fn loopback_zotero_malformed_tags_fail_closed() {
        let (port, handle) = spawn_http_server(1, |_, stream| {
            const BAD: &str =
                r#"[{"key":"BAD1","version":1,"data":{"title":"Corrupt","tags":[{"tag":123}]}}]"#;
            write_http_response(
                stream,
                "200 OK",
                &[("Content-Type", "application/json")],
                BAD.as_bytes(),
            );
        });
        let cfg = ZoteroConfig {
            api_key: SecretString::from("k".to_owned()),
            library_type: LibraryType::Users,
            library_id: "1".to_owned(),
            inbox_tag: "to-pocketbook".to_owned(),
            done_tag: "sent-to-pocketbook".to_owned(),
            failed_tag: "pocketbook-failed".to_owned(),
            collection: None,
            api_base: format!("http://127.0.0.1:{port}"),
        };
        let client = SafeHttpClient::new_loopback_for_test(port);
        let err = ZoteroInbox::new(&client, cfg).pending().unwrap_err();
        assert!(matches!(err, NetError::Parse(_)), "got {err:?}");
        handle.join().unwrap();
    }

    #[test]
    fn loopback_patch_303_rewrites_to_get_and_503_not_retried() {
        let patch_503_hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&patch_503_hits);
        let (port, handle) = spawn_http_server(4, move |req, stream| match req.target.as_str() {
            "/redir303" => {
                write_http_response(stream, "303 See Other", &[("Location", "/after303")], b"");
            }
            "/after303" => {
                assert_eq!(req.method, "GET");
                assert_eq!(req.body, [] as [u8; 0]);
                assert!(
                    req.headers
                        .iter()
                        .all(|(k, _)| k != "zotero-api-key" && k != "if-unmodified-since-version")
                );
                write_http_response(stream, "200 OK", &[], b"rewritten");
            }
            "/patch503" => {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                write_http_response(stream, "503 Service Unavailable", &[], b"busy");
            }
            "/cross-origin" => write_http_response(
                stream,
                "307 Temporary Redirect",
                &[("Location", "http://127.0.0.1:9999/x")],
                b"",
            ),
            _ => write_http_response(stream, "404 Not Found", &[], b""),
        });
        let client = SafeHttpClient::new_loopback_for_test(port);
        let hdrs = &[
            ("Zotero-API-Key", "secret"),
            ("If-Unmodified-Since-Version", "7"),
        ];
        let u303 = client
            .parse_url(&format!("http://127.0.0.1:{port}/redir303"))
            .unwrap();
        let resp = client.patch_json_bounded(&u303, hdrs, b"{}", 1024).unwrap();
        assert_eq!(resp.body, b"rewritten");

        let u503 = client
            .parse_url(&format!("http://127.0.0.1:{port}/patch503"))
            .unwrap();
        let resp503 = client.patch_json_bounded(&u503, hdrs, b"{}", 1024).unwrap();
        assert_eq!(resp503.status, 503);
        assert_eq!(patch_503_hits.load(Ordering::SeqCst), 1);

        let ux = client
            .parse_url(&format!("http://127.0.0.1:{port}/cross-origin"))
            .unwrap();
        assert!(matches!(
            client.patch_json_bounded(&ux, hdrs, b"{}", 1024),
            Err(NetError::Policy(_))
        ));
        handle.join().unwrap();
    }

    fn spawn_loopback_smtp_server() -> (u16, Arc<std::sync::Mutex<String>>, thread::JoinHandle<()>)
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(std::sync::Mutex::new(String::new()));
        let recv_srv = Arc::clone(&received);

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"220 localhost ESMTP ready\r\n");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut in_data, mut log) = (false, String::new());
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
        (port, received, handle)
    }

    #[test]
    fn loopback_smtp_mime_framing_and_attachment_guards() {
        let (port, received, srv) = spawn_loopback_smtp_server();
        let cfg = SmtpConfig {
            host: "127.0.0.1".to_owned(),
            port,
            username: "sender@example.com".to_owned(),
            password: SecretString::from("super-secret-smtp-pass".to_owned()),
            sender: "sender@example.com".to_owned(),
            recipient: "reader@pbsync.com".to_owned(),
        };
        assert!(!format!("{cfg:?}").contains("super-secret-smtp-pass"));

        let tmp = std::env::temp_dir().join(format!("arxiv2pb_smtp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(matches!(
            send_files_loopback_plaintext_for_test(std::slice::from_ref(&tmp), &cfg),
            Err(NetError::InvalidAttachment(_))
        ));

        let big_file = tmp.join("too_big.epub");
        std::fs::File::create(&big_file)
            .unwrap()
            .set_len(20 * 1024 * 1024 + 1)
            .unwrap();
        assert!(matches!(
            send_files_loopback_plaintext_for_test(std::slice::from_ref(&big_file), &cfg),
            Err(NetError::AttachmentTooLarge { .. })
        ));

        let epub_file = tmp.join("Vaswani 2017 - Attention.epub");
        std::fs::write(&epub_file, b"PK\x03\x04fake-epub-bytes").unwrap();
        #[cfg(unix)]
        {
            let link = tmp.join("linked.epub");
            std::os::unix::fs::symlink(&epub_file, &link).unwrap();
            assert!(matches!(
                send_files_loopback_plaintext_for_test(std::slice::from_ref(&link), &cfg),
                Err(NetError::InvalidAttachment(_))
            ));
        }
        send_files_loopback_plaintext_for_test(std::slice::from_ref(&epub_file), &cfg).unwrap();
        let _ = std::fs::remove_dir_all(&tmp);

        srv.join().unwrap();
        let transcript = received.lock().unwrap().clone();
        assert!(transcript.contains("MAIL FROM:<sender@example.com>"));
        assert!(transcript.contains("RCPT TO:<reader@pbsync.com>"));
        assert!(transcript.contains("application/epub+zip"));
        assert!(transcript.contains("Vaswani 2017 - Attention.epub"));
    }
}
