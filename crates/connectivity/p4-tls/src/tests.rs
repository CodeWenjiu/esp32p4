//! Real TLS on the host. No campus credentials, external DNS or external peers.
extern crate std;

use super::*;
use core::{
    future::poll_fn,
    pin::pin,
    task::{Context, Poll, Waker},
};
use embedded_io_async::{ErrorKind, ErrorType, Read, Write};
use std::{
    format, fs,
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    vec,
};

struct Fixture {
    dir: PathBuf,
    server: Option<Child>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(server) = &mut self.server {
            let _ = server.kill();
            let _ = server.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn openssl(dir: &Path, args: &[&str]) {
    let output = Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run the tests inside nix develop with openssl");
    assert!(
        output.status.success(),
        "openssl failed: {:?}",
        output.stderr
    );
}

impl Fixture {
    fn certificates() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("p4-tls-{}-{nonce}", std::process::id()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir).unwrap();
        let fixture = Self { dir, server: None };
        let dir = &fixture.dir;
        openssl(
            dir,
            &[
                "req",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-x509",
                "-sha256",
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
                "-subj",
                "/CN=P4 temporary CA",
                "-days",
                "10",
                "-addext",
                "basicConstraints=critical,CA:TRUE",
                "-addext",
                "keyUsage=critical,keyCertSign,cRLSign",
            ],
        );
        openssl(
            dir,
            &["x509", "-in", "ca.pem", "-outform", "DER", "-out", "ca.der"],
        );
        openssl(
            dir,
            &[
                "req",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-keyout",
                "leaf.key",
                "-out",
                "leaf.csr",
                "-subj",
                "/CN=localhost",
            ],
        );
        fs::write(dir.join("leaf.ext"), "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost\n").unwrap();
        openssl(
            dir,
            &[
                "x509",
                "-req",
                "-in",
                "leaf.csr",
                "-CA",
                "ca.pem",
                "-CAkey",
                "ca.key",
                "-sha256",
                "-set_serial",
                "42",
                "-days",
                "1",
                "-extfile",
                "leaf.ext",
                "-out",
                "leaf.pem",
            ],
        );
        fixture
    }

    fn new() -> (Self, SocketAddrV4) {
        let mut fixture = Self::certificates();
        let dir = &fixture.dir;
        // -HTTP serves the file verbatim, including our own HTTP/1.1 framing.
        fs::write(dir.join("index.txt"), RESPONSE).unwrap();
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        fixture.server = Some(
            Command::new("openssl")
                .current_dir(dir)
                .args([
                    "s_server",
                    "-quiet",
                    "-HTTP",
                    "-accept",
                    &format!("{addr}"),
                    "-cert",
                    "leaf.pem",
                    "-key",
                    "leaf.key",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        (fixture, addr)
    }

    fn connect(&mut self, addr: SocketAddrV4) -> Socket {
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(stream) = TcpStream::connect(addr) {
                let timeout = Some(Duration::from_secs(5));
                stream.set_read_timeout(timeout).unwrap();
                stream.set_write_timeout(timeout).unwrap();
                return Socket(stream);
            }
            assert!(Instant::now() < limit, "loopback TLS server did not start");
            assert!(self.server.as_mut().unwrap().try_wait().unwrap().is_none());
            thread::sleep(Duration::from_millis(10));
        }
    }
}

const REQUEST: &[u8] = b"GET /index.txt HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
const RESPONSE: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nlocal-ok";
struct Socket(TcpStream);

impl ErrorType for Socket {
    type Error = ErrorKind;
}

async fn suspend() {
    let mut first = true;
    poll_fn(|cx| {
        if core::mem::take(&mut first) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await
}

impl Read for Socket {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
        suspend().await;
        let n = buf.len().min(131);
        std::io::Read::read(&mut self.0, &mut buf[..n]).map_err(|_| ErrorKind::Other)
    }
}

impl Write for Socket {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        suspend().await;
        std::io::Write::write(&mut self.0, &buf[..buf.len().min(97)]).map_err(|_| ErrorKind::Other)
    }
    async fn flush(&mut self) -> Result<(), ErrorKind> {
        std::io::Write::flush(&mut self.0).map_err(|_| ErrorKind::Other)
    }
}

fn drive<T>(future: impl Future<Output = T>) -> T {
    let mut task = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..20_000 {
        if let Poll::Ready(output) = task.as_mut().poll(&mut cx) {
            return output;
        }
    }
    panic!("TLS session stalled");
}

#[test]
fn local_https_checks_chain_name_expiry_and_erases_storage() {
    let (mut fixture, addr) = Fixture::new();
    let ca = fs::read(fixture.dir.join("ca.der")).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut storage = vec![0u8; STORAGE];
    drive(async {
        let mut connection = Connection::open(
            fixture.connect(addr),
            &mut storage,
            "localhost",
            now,
            &[1; 32],
            &ca,
        )
        .await
        .unwrap();
        let mut body = [0; 8];
        let length = network::http::exchange(&mut connection, REQUEST, &mut body)
            .await
            .unwrap();
        assert_eq!(&body[..length], b"local-ok");
    });
    assert!(storage.iter().all(|&byte| byte == 0));
    // BearSSL's bearssl_x509.h distinguishes these from unrelated protocol errors.
    const EXPIRED: i32 = 54;
    const BAD_SERVER_NAME: i32 = 56;
    const NOT_TRUSTED: i32 = 62;
    for (host, at, trust, seed, expected) in [
        ("wrong.invalid", now, ca.as_slice(), 2, BAD_SERVER_NAME),
        ("localhost", now + 3 * 86_400, ca.as_slice(), 3, EXPIRED),
        ("localhost", now, &[][..], 4, NOT_TRUSTED),
    ] {
        let seed = [seed; 32];
        let result = drive(Connection::open(
            fixture.connect(addr),
            &mut storage,
            host,
            at,
            &seed,
            trust,
        ));
        assert_eq!(
            result.err(),
            Some(Error::Protocol(expected)),
            "unexpected certificate check for {host} at {at}"
        );
        assert!(storage.iter().all(|&byte| byte == 0));
    }
}

/// The first write suspends. Dropping the handshake here must wipe the
/// reservation even though a TLS record is still waiting for delivery.
#[test]
fn cancellation_and_io_error_release_the_engine() {
    struct Broken;
    impl ErrorType for Broken {
        type Error = ErrorKind;
    }
    impl Read for Broken {
        async fn read(&mut self, _: &mut [u8]) -> Result<usize, ErrorKind> {
            Err(ErrorKind::Other)
        }
    }
    impl Write for Broken {
        async fn write(&mut self, _: &[u8]) -> Result<usize, ErrorKind> {
            suspend().await;
            Err(ErrorKind::Other)
        }
        async fn flush(&mut self) -> Result<(), ErrorKind> {
            Ok(())
        }
    }
    let mut storage = vec![0; STORAGE];
    {
        let mut cx = Context::from_waker(Waker::noop());
        let mut future = pin!(Connection::connect(
            Broken,
            &mut storage,
            "localhost",
            1_800_000_000,
            &[5; 32]
        ));
        assert!(future.as_mut().poll(&mut cx).is_pending());
    }
    assert!(storage.iter().all(|&byte| byte == 0));
    assert!(matches!(
        drive(Connection::connect(
            Broken,
            &mut storage,
            "localhost",
            1_800_000_000,
            &[6; 32]
        )),
        Err(Error::Io)
    ));
    assert!(storage.iter().all(|&byte| byte == 0));
}

/// Exercise the same HTTP bytes, framing and scheduler as the Mini. Only
/// socket creation and the test CA differ. No campus DNS lookup is possible.
#[test]
fn course_over_https_reads_back_a_lost_submission() {
    use course_schedule::{
        Time,
        service::{Credentials, Service, Stage, Step, Transport, TransportError},
    };
    use std::io::{BufRead, BufReader};
    struct Loopback {
        fixture: Fixture,
        addr: SocketAddrV4,
        count: u8,
    }
    impl Transport for Loopback {
        async fn exchange(
            &mut self,
            request: &[u8],
            response: &mut [u8],
        ) -> Result<usize, TransportError> {
            self.count += 1;
            let ca = fs::read(self.fixture.dir.join("ca.der")).unwrap();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let mut storage = vec![0; STORAGE];
            let mut tls = Connection::open(
                self.fixture.connect(self.addr),
                &mut storage,
                "localhost",
                now,
                &[self.count; 32],
                &ca,
            )
            .await
            .unwrap();
            network::http::exchange(&mut tls, request, response)
                .await
                .map_err(|_| TransportError::Network)
        }
    }

    let mut fixture = Fixture::certificates();
    fixture.server = Some(
        Command::new("python3")
            .args(["-I", "-c", include_str!("../tests/course_server.py")])
            .current_dir(&fixture.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = fixture.server.as_mut().unwrap().stdout.take().unwrap();
    let port = BufReader::new(stdout)
        .lines()
        .next()
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut transport = Loopback {
        fixture,
        addr,
        count: 0,
    };
    let mut service = Service::<16>::new();
    let mut request = [0; 2048];
    let mut response = vec![0; 32768];
    let mut step = || {
        let result = drive(service.step(
            &mut transport,
            Credentials {
                username: "fixture",
                password: "A+B & C",
            },
            &mut request,
            &mut response,
            || Time::new(20537, 37500, 0).ok(),
        ));
        assert!(request.iter().chain(&response).all(|&b| b == 0));
        result
    };
    assert_eq!(step(), Step::LoggedIn);
    assert_eq!(
        step(),
        Step::Refreshed {
            total: 1,
            confirmed: 0
        }
    );
    assert!(matches!(step(), Step::Failed(Stage::Submit, _)));
    assert_eq!(
        step(),
        Step::Refreshed {
            total: 1,
            confirmed: 1
        }
    );
    assert!(matches!(step(), Step::Wait(_)));
    assert_eq!(transport.count, 5);
}
