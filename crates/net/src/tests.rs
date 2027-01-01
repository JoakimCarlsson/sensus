//! Tests with servers on this machine.

use crate::{
    Client, Config, Cookie, Error, Event, Head, Jar, Partition, Proxy, Request, SiteContext,
    Version, format_date, parse_date,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use url::Url;

/// Reads the head of a request and returns its lines.
fn read_head(stream: &mut BufReader<TcpStream>) -> Option<Vec<String>> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end().to_owned();
        if line.is_empty() {
            return Some(lines);
        }
        lines.push(line);
    }
}

/// Starts a server that calls `answer` for each connection. Returns its port.
fn serve(answer: impl Fn(BufReader<TcpStream>) + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answer = Arc::new(answer);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let answer = answer.clone();
            thread::spawn(move || answer(BufReader::new(stream.unwrap())));
        }
    });
    port
}

/// Sends a request and waits for all of the response.
fn fetch(client: &Client, request: Request) -> Result<(Head, Vec<u8>), Error> {
    let (sender, receiver) = mpsc::channel();
    client.start(request, move |event| {
        let _ = sender.send(event);
    });
    let (mut head, mut body) = (None, Vec::new());
    for event in receiver {
        match event {
            Event::Head(found) => head = Some(*found),
            Event::Data(data) => body.extend(data),
            Event::End(_) => break,
            Event::Failed(error) => return Err(error),
        }
    }
    Ok((head.unwrap(), body))
}

/// Creates a request for a path on a local port.
fn get(port: u16, path: &str) -> Request {
    let url = Url::parse(&format!("http://127.0.0.1:{port}{path}"), None).unwrap();
    Request::new("GET", url)
}

/// Answers requests by their path until the connection ends.
fn answer_by_path(mut stream: BufReader<TcpStream>) {
    while let Some(head) = read_head(&mut stream) {
        let path = head[0].split(' ').nth(1).unwrap().to_owned();
        let reply: &[u8] = match path.as_str() {
            "/chunked" => {
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;x=y\r\n world\r\n0\r\nA: b\r\n\r\n"
            }
            "/none" => b"HTTP/1.1 204 No Content\r\n\r\n",
            "/early" => b"HTTP/1.1 103 Early Hints\r\nLink: x\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
            "/close" => b"HTTP/1.1 200 OK\r\n\r\nuntil the end",
            "/stray" => b"TESTHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
            "/noise" => b"NOISEHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
            "/short" => b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort",
            _ => b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nX-A: \xe9\r\n\r\nbody",
        };
        stream.get_mut().write_all(reply).unwrap();
        if matches!(path.as_str(), "/close" | "/short") {
            return;
        }
    }
}

#[test]
fn bodies_end_in_all_ways() {
    let port = serve(answer_by_path);
    let client = Client::new(Config::default());
    let text = |path: &str| {
        fetch(&client, get(port, path))
            .map(|(head, body)| (head.status, String::from_utf8(body).unwrap()))
    };
    for _ in 0..3 {
        assert_eq!(text("/chunked"), Ok((200, "hello world".into())));
        assert_eq!(text("/none"), Ok((204, String::new())));
        assert_eq!(text("/early"), Ok((200, "ok".into())));
        assert_eq!(text("/length"), Ok((200, "body".into())));
        assert_eq!(text("/stray"), Ok((200, "ok".into())));
        assert_eq!(text("/noise"), Err(Error::Protocol("not HTTP")));
        assert_eq!(text("/close"), Ok((200, "until the end".into())));
        assert_eq!(text("/short"), Err(Error::Incomplete));
    }
    let (head, _) = fetch(&client, get(port, "/x")).unwrap();
    assert_eq!(head.headers.get("x-a"), Some("é"));
    assert_eq!(head.version, Version::Http11);
}

#[test]
fn connections_are_shared_and_limited() {
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    let port = serve(move |stream| {
        count.fetch_add(1, Ordering::SeqCst);
        answer_by_path(stream);
    });
    let client = Client::new(Config::default());
    let (sender, receiver) = mpsc::channel();
    for _ in 0..200 {
        let sender = sender.clone();
        client.start(get(port, "/x"), move |event| {
            if matches!(event, Event::End(_)) {
                sender.send(()).unwrap();
            }
        });
    }
    for _ in 0..200 {
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert!(connections.load(Ordering::SeqCst) <= 6);
}

#[test]
fn a_closed_connection_is_replaced() {
    let port = serve(|mut stream| {
        read_head(&mut stream);
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
        stream.get_mut().write_all(reply).unwrap();
        read_head(&mut stream);
    });
    let client = Client::new(Config::default());
    for _ in 0..5 {
        assert_eq!(fetch(&client, get(port, "/")).unwrap().1, b"ok");
    }
}

#[test]
fn failures_are_told_apart() {
    let client = Client::new(Config::default());
    let unused = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_eq!(fetch(&client, get(unused, "/")).err(), Some(Error::Refused));
    let missing = Url::parse("http://no-such-host.invalid/", None).unwrap();
    assert_eq!(
        fetch(&client, Request::new("GET", missing)).err(),
        Some(Error::Lookup)
    );
    let mut request = get(unused, "/");
    request.private = false;
    assert_eq!(fetch(&client, request).err(), Some(Error::Blocked));
    let silent = serve(|mut stream| {
        let _ = stream.read(&mut [0; 1]);
        thread::sleep(Duration::from_secs(5));
    });
    let mut request = get(silent, "/");
    request.deadline = Some(Instant::now() + Duration::from_millis(100));
    assert_eq!(fetch(&client, request).err(), Some(Error::TimedOut));
}

#[test]
fn proxies_forward_and_tunnel() {
    let port = serve(answer_by_path);
    let forward = serve(|mut stream| {
        while let Some(head) = read_head(&mut stream) {
            let body = head.join("|");
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.get_mut().write_all(reply.as_bytes()).unwrap();
        }
    });
    let client = Client::new(Config::default());
    let mut request = get(port, "/x");
    let proxy = Proxy::parse(&format!("a:b%20c@127.0.0.1:{forward}")).unwrap();
    request.proxy = Some(Arc::new(proxy));
    let (_, body) = fetch(&client, request).unwrap();
    let body = String::from_utf8(body).unwrap();
    assert!(
        body.starts_with(&format!("GET http://127.0.0.1:{port}/x HTTP/1.1")),
        "{body}"
    );
    assert!(
        body.contains("Proxy-Authorization: Basic YTpiIGM="),
        "{body}"
    );

    let socks = serve(move |mut stream| {
        let mut hello = [0; 4];
        stream.read_exact(&mut hello).unwrap();
        assert_eq!(hello, [5, 2, 0, 2]);
        stream.get_mut().write_all(&[5, 2]).unwrap();
        let mut login = [0; 5];
        stream.read_exact(&mut login).unwrap();
        assert_eq!(&login, b"\x01\x01a\x01b");
        stream.get_mut().write_all(&[1, 0]).unwrap();
        let mut target = [0; 10];
        stream.read_exact(&mut target).unwrap();
        assert_eq!(target[..8], [5, 1, 0, 1, 127, 0, 0, 1]);
        stream
            .get_mut()
            .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
            .unwrap();
        answer_by_path(stream);
    });
    let mut request = get(port, "/x");
    let proxy = Proxy::parse(&format!("socks5://a:b@127.0.0.1:{socks}")).unwrap();
    request.proxy = Some(Arc::new(proxy));
    assert_eq!(fetch(&client, request).unwrap().1, b"body");
}

#[test]
fn bodies_wait_until_they_are_of_use() {
    const SIZE: usize = 64 << 20;
    let port = serve(|mut stream| {
        read_head(&mut stream);
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\n\r\n");
        stream.get_mut().write_all(head.as_bytes()).unwrap();
        let _ = stream.get_mut().write_all(&vec![1; SIZE]);
    });
    let client = Client::new(Config::default());
    let (sender, receiver) = mpsc::channel();
    let mut request = get(port, "/");
    request.most_ahead = Some(1 << 20);
    let handle = client.start(request, move |event| sender.send(event).unwrap());
    let mut sum = 0;
    loop {
        let mut came = 0;
        while let Ok(event) = receiver.recv_timeout(Duration::from_millis(200)) {
            match event {
                Event::Data(data) => came += data.len(),
                Event::End(_) => {
                    assert_eq!(sum + came, SIZE);
                    return;
                }
                Event::Failed(error) => panic!("{error:?}"),
                Event::Head(_) => {}
            }
        }
        assert!((1 << 20..2 << 20).contains(&came), "{came} bytes came");
        sum += came;
        handle.took(Some(came));
        if sum > 8 << 20 {
            handle.took(None);
        }
    }
}

#[test]
fn upgraded_connections_carry_bytes_both_ways() {
    let port = serve(|mut stream| {
        read_head(&mut stream);
        let reply = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\nfirst";
        stream.get_mut().write_all(reply).unwrap();
        let mut bytes = [0; 4];
        stream.read_exact(&mut bytes).unwrap();
        stream.get_mut().write_all(&bytes).unwrap();
    });
    let client = Client::new(Config::default());
    let (sender, receiver) = mpsc::channel();
    let mut request = get(port, "/");
    request.upgrade = true;
    let handle = client.start(request, move |event| sender.send(event).unwrap());
    let next = || receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Head(head) if head.status == 101));
    assert!(matches!(next(), Event::Data(data) if data == b"first"));
    handle.write(b"ping".to_vec());
    assert!(matches!(next(), Event::Data(data) if data == b"ping"));
    assert!(matches!(next(), Event::End(_)));
}

#[test]
#[ignore = "needs the internet"]
fn real_servers_answer() {
    let client = Client::new(Config::default());
    for (address, version) in [
        ("https://www.wikipedia.org/", Version::Http2),
        ("https://example.com/", Version::Http2),
        ("https://www.rust-lang.org/", Version::Http2),
    ] {
        let start = Instant::now();
        let request = Request::new("GET", Url::parse(address, None).unwrap());
        let (head, body) = fetch(&client, request).unwrap();
        println!(
            "{address} {} {:?} {} bytes {:?} {:?}",
            head.status,
            head.version,
            body.len(),
            start.elapsed(),
            head.tls
                .as_ref()
                .map(|tls| (&tls.protocol, &tls.cipher, &tls.group))
        );
        assert_eq!(head.version, version, "{address}");
    }
    for address in [
        "https://expired.badssl.com/",
        "https://self-signed.badssl.com/",
        "https://wrong.host.badssl.com/",
    ] {
        let mut request = Request::new("GET", Url::parse(address, None).unwrap());
        let error = fetch(&client, request.clone()).err().unwrap();
        println!("{address} {error}");
        assert!(matches!(error, Error::Certificate(_)));
        request.insecure = true;
        assert_eq!(fetch(&client, request).unwrap().0.status, 200);
    }
}

#[test]
fn dates_are_read_and_written() {
    assert_eq!(
        parse_date("Sun, 06 Nov 1994 08:49:37 GMT"),
        Some(784_111_777)
    );
    assert_eq!(
        parse_date("Sunday, 06-Nov-94 08:49:37 GMT"),
        Some(784_111_777)
    );
    assert_eq!(parse_date("Sun Nov  6 08:49:37 1994"), Some(784_111_777));
    assert_eq!(parse_date("nonsense"), None);
    assert_eq!(format_date(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
    assert_eq!(format_date(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
}

#[test]
fn cookies_follow_their_attributes() {
    let url = |text: &str| Url::parse(text, None).unwrap();
    let page = url("https://a.example.com/dir/page");
    let mut jar = Jar::default();
    for text in [
        "plain=1",
        "wide=2; Domain=example.com; Path=/",
        "deep=3; Path=/dir/page",
        "secret=4; HttpOnly; Path=/; SameSite=None; Secure",
        "strict=5; SameSite=Strict; Path=/",
        "gone=6; Max-Age=0",
        "other=7; Domain=other.com",
        "suffix=8; Domain=com",
        "__Host-bad=9; Secure; Domain=example.com",
    ] {
        if let Some(cookie) = Cookie::parse(text, &page, false, SiteContext::Same) {
            jar.store(cookie, false);
        }
    }
    let header = |address: &str, script: bool, context| {
        let address = url(address);
        jar.header(&address, script, context, &Partition::new(None, &address))
    };
    assert_eq!(
        header("https://a.example.com/dir/page", false, SiteContext::Same),
        "deep=3; plain=1; wide=2; secret=4; strict=5"
    );
    assert_eq!(
        header("http://b.example.com/", true, SiteContext::Same),
        "wide=2"
    );
    assert_eq!(
        header("https://a.example.com/", true, SiteContext::Same),
        "wide=2; strict=5"
    );
    assert_eq!(
        header("https://a.example.com/", false, SiteContext::Cross),
        "secret=4"
    );
    assert_eq!(
        header(
            "https://a.example.com/",
            false,
            SiteContext::CrossNavigation
        ),
        "wide=2; secret=4"
    );
}
