use super::{
    CommandReceipt, CommandRequest, HostError, HostHandler, MAX_EVENT_PAGE, PROTOCOL_VERSION,
    SessionSnapshot, decode_events, valid_event_page,
};
use crate::envelope::EventEnvelope;
use fs2::FileExt;
use leveler_core::{EventId, SessionId};
use leveler_storage::EventRecord;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::VecDeque,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const WATCH_TIMEOUT: Duration = Duration::from_secs(10);
const WATCH_INTERVAL: Duration = Duration::from_millis(100);
const TOKEN_LEN: usize = 72;
const CAPABILITIES: &[&str] = &[
    "durable_commands",
    "snapshots",
    "event_cursor",
    "interactions",
];

/// The IPC root and product namespace are supplied by the application.
#[derive(Debug, Clone)]
pub struct HostEndpoint {
    root: PathBuf,
    product: String,
}

impl HostEndpoint {
    pub fn new(root: PathBuf, product: String) -> Result<Self, HostError> {
        if !root.is_absolute()
            || product.is_empty()
            || product.len() > 40
            || !product
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(HostError::InvalidRequest);
        }
        Ok(Self { root, product })
    }

    fn directory(&self) -> PathBuf {
        self.root.join(&self.product)
    }

    pub fn socket_path(&self) -> PathBuf {
        self.directory().join("host.sock")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    version: u16,
    product: String,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Welcome {
    version: u16,
    capabilities: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Ping,
    Command {
        request: CommandRequest,
    },
    Snapshot {
        session: SessionId,
    },
    Events {
        session: SessionId,
        after: i64,
        limit: u32,
        wait: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response {
    Pong,
    Receipt { receipt: CommandReceipt },
    Snapshot { snapshot: SessionSnapshot },
    Events { events: Vec<EventRecord> },
}

pub struct Host {
    listener: UnixListener,
    endpoint: HostEndpoint,
    token: String,
    handler: Arc<dyn HostHandler>,
    cleanup: SocketCleanup,
}

struct SocketCleanup {
    path: PathBuf,
    device: u64,
    inode: u64,
    _lock: File,
}

impl Drop for SocketCleanup {
    fn drop(&mut self) {
        if let Ok(info) = fs::symlink_metadata(&self.path)
            && info.dev() == self.device
            && info.ino() == self.inode
            && info.file_type().is_socket()
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Host {
    /// Bind a private socket. Call inside a Tokio runtime.
    pub fn bind(endpoint: HostEndpoint, handler: Arc<dyn HostHandler>) -> Result<Self, HostError> {
        let directory = endpoint.directory();
        fs::create_dir_all(&endpoint.root).map_err(|_| HostError::Transport)?;
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return Err(HostError::Transport),
        }
        check_directory(&directory)?;
        let lock = private_open(&directory.join("host.lock"), true)?;
        FileExt::try_lock_exclusive(&lock).map_err(|error| {
            if error.kind() == ErrorKind::WouldBlock {
                HostError::AlreadyRunning
            } else {
                HostError::Transport
            }
        })?;
        let token = load_or_create_token(&directory)?;
        let path = endpoint.socket_path();
        match fs::symlink_metadata(&path) {
            Ok(info) if info.file_type().is_socket() && info.uid() == local_uid() => {
                fs::remove_file(&path).map_err(|_| HostError::Transport)?;
            }
            Ok(_) => return Err(HostError::Unauthorized),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(HostError::Transport),
        }
        let listener = UnixListener::bind(&path).map_err(|_| HostError::Transport)?;
        let info = fs::symlink_metadata(&path).map_err(|_| HostError::Transport)?;
        let cleanup = SocketCleanup {
            path,
            device: info.dev(),
            inode: info.ino(),
            _lock: lock,
        };
        fs::set_permissions(&cleanup.path, fs::Permissions::from_mode(0o600))
            .map_err(|_| HostError::Transport)?;
        Ok(Self {
            listener,
            endpoint,
            token,
            handler,
            cleanup,
        })
    }

    /// Admit clients only after recovery has run under the socket lease.
    pub async fn serve(self, stop: CancellationToken) -> Result<(), HostError> {
        self.handler.start().await?;
        let mut connections = JoinSet::new();
        let outcome = loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => break Ok(()),
                _ = connections.join_next(), if !connections.is_empty() => {},
                accepted = self.listener.accept(), if connections.len() < MAX_CONNECTIONS => {
                    let stream = match accepted {
                        Ok((stream, _)) => stream,
                        Err(_) => break Err(HostError::Transport),
                    };
                    let product = self.endpoint.product.clone();
                    let token = self.token.clone();
                    let handler = self.handler.clone();
                    let stop = stop.clone();
                    connections.spawn(async move {
                        let _ = serve_connection(stream, &product, &token, handler.as_ref(), stop).await;
                    });
                },
            }
        };
        connections.shutdown().await;
        let shutdown = self.handler.shutdown().await;
        drop(self.cleanup);
        outcome.and(shutdown)
    }
}

fn local_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn check_directory(path: &Path) -> Result<(), HostError> {
    let info = fs::symlink_metadata(path).map_err(|_| HostError::Transport)?;
    if !info.is_dir() || info.uid() != local_uid() || info.mode() & 0o777 != 0o700 {
        return Err(HostError::Unauthorized);
    }
    Ok(())
}

fn private_open(path: &Path, write: bool) -> Result<File, HostError> {
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .create(write)
        .truncate(false)
        .mode(0o600)
        .custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        )
        .open(path)
        .map_err(|_| HostError::Transport)?;
    let info = file.metadata().map_err(|_| HostError::Transport)?;
    if !info.is_file() || info.uid() != local_uid() || info.mode() & 0o777 != 0o600 {
        return Err(HostError::Unauthorized);
    }
    Ok(file)
}

fn read_token(path: &Path) -> Result<String, HostError> {
    let file = private_open(path, false)?;
    let mut token = String::new();
    file.take((TOKEN_LEN + 1) as u64)
        .read_to_string(&mut token)
        .map_err(|_| HostError::Unauthorized)?;
    if token.len() != TOKEN_LEN || !token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return Err(HostError::Unauthorized);
    }
    Ok(token)
}

fn load_or_create_token(directory: &Path) -> Result<String, HostError> {
    let path = directory.join("host.auth");
    match fs::symlink_metadata(&path) {
        Ok(_) => return read_token(&path),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(HostError::Transport),
    }
    let token = format!("{}{}", EventId::generate(), EventId::generate());
    let temporary = directory.join(format!(".host-auth-{}", EventId::generate()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|_| HostError::Transport)?;
    let saved = file
        .write_all(token.as_bytes())
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temporary, &path));
    if saved.is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(HostError::Transport);
    }
    read_token(&path)
}

fn authentic(presented: &str, token: &str) -> bool {
    presented.len() == TOKEN_LEN
        && presented
            .bytes()
            .zip(token.bytes())
            .fold(0, |diff, (left, right)| diff | (left ^ right))
            == 0
}

fn local_peer(stream: &UnixStream) -> Result<(), HostError> {
    if stream
        .peer_cred()
        .map_err(|_| HostError::Unauthorized)?
        .uid()
        != local_uid()
    {
        return Err(HostError::Unauthorized);
    }
    Ok(())
}

async fn read<T: DeserializeOwned>(
    stream: &mut UnixStream,
    deadline: Duration,
) -> Result<T, HostError> {
    timeout(deadline, async {
        let size = stream.read_u32().await.map_err(|_| HostError::Transport)? as usize;
        if size == 0 || size > MAX_FRAME {
            return Err(HostError::FrameTooLarge);
        }
        let mut body = vec![0u8; size];
        stream
            .read_exact(&mut body)
            .await
            .map_err(|_| HostError::Transport)?;
        serde_json::from_slice(&body).map_err(|_| HostError::InvalidRequest)
    })
    .await
    .map_err(|_| HostError::Timeout)?
}

async fn write<T: Serialize>(stream: &mut UnixStream, frame: &T) -> Result<(), HostError> {
    #[derive(Default)]
    struct FrameBuffer {
        bytes: Vec<u8>,
        exceeded: bool,
    }
    impl Write for FrameBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > MAX_FRAME - self.bytes.len() {
                self.exceeded = true;
                return Err(std::io::Error::other("local frame limit"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut buffer = FrameBuffer::default();
    serde_json::to_writer(&mut buffer, frame).map_err(|_| {
        if buffer.exceeded {
            HostError::FrameTooLarge
        } else {
            HostError::InvalidRequest
        }
    })?;
    let body = buffer.bytes;
    timeout(IO_TIMEOUT, async {
        stream.write_u32(body.len() as u32).await?;
        stream.write_all(&body).await
    })
    .await
    .map_err(|_| HostError::Timeout)?
    .map_err(|_| HostError::Transport)
}

async fn serve_connection(
    mut stream: UnixStream,
    product: &str,
    token: &str,
    handler: &dyn HostHandler,
    stop: CancellationToken,
) -> Result<(), HostError> {
    local_peer(&stream)?;
    let hello = read::<Hello>(&mut stream, IO_TIMEOUT).await;
    let welcome = hello.and_then(|hello| {
        if hello.product != product || !authentic(&hello.token, token) {
            return Err(HostError::Unauthorized);
        }
        if hello.version != PROTOCOL_VERSION {
            return Err(HostError::UnsupportedVersion);
        }
        Ok(Welcome {
            version: PROTOCOL_VERSION,
            capabilities: CAPABILITIES.iter().map(|name| name.to_string()).collect(),
        })
    });
    write(&mut stream, &welcome).await?;
    welcome?;
    let result = match read::<Request>(&mut stream, IO_TIMEOUT).await {
        Ok(Request::Ping) => Ok(Response::Pong),
        Ok(Request::Command { request }) => handler
            .command(request)
            .await
            .map(|receipt| Response::Receipt { receipt }),
        Ok(Request::Snapshot { session }) => handler
            .snapshot(&session)
            .await
            .map(|snapshot| Response::Snapshot { snapshot }),
        Ok(Request::Events {
            session,
            after,
            limit,
            wait,
        }) if valid_event_page(after, limit) => watch(handler, &session, after, limit, wait, stop)
            .await
            .map(|events| Response::Events { events }),
        Ok(Request::Events { .. }) => Err(HostError::InvalidRequest),
        Err(error) => Err(error),
    };
    match write(&mut stream, &result).await {
        Err(HostError::FrameTooLarge) => {
            write(&mut stream, &Err::<Response, _>(HostError::FrameTooLarge)).await
        }
        sent => sent,
    }
}

async fn watch(
    handler: &dyn HostHandler,
    session: &SessionId,
    after: i64,
    limit: u32,
    wait: bool,
    stop: CancellationToken,
) -> Result<Vec<EventRecord>, HostError> {
    let deadline = Instant::now() + WATCH_TIMEOUT;
    loop {
        let rows = handler.event_rows(session, after, limit).await?;
        if !wait || !rows.is_empty() || Instant::now() >= deadline {
            return Ok(rows);
        }
        tokio::select! {
            () = stop.cancelled() => return Err(HostError::Transport),
            () = sleep(WATCH_INTERVAL) => {},
        }
    }
}

/// Each request connects and authenticates independently. On a lost reply use
/// the same command request again, or keep reading from the event cursor.
#[derive(Clone)]
pub struct HostClient {
    endpoint: HostEndpoint,
    capabilities: Vec<String>,
}

impl HostClient {
    pub async fn connect(endpoint: HostEndpoint) -> Result<Self, HostError> {
        let (mut stream, welcome) = connect(&endpoint).await?;
        write(&mut stream, &Request::Ping).await?;
        let response = read::<Result<Response, HostError>>(&mut stream, IO_TIMEOUT).await??;
        if !matches!(response, Response::Pong) {
            return Err(HostError::InvalidRequest);
        }
        Ok(Self {
            endpoint,
            capabilities: welcome.capabilities,
        })
    }

    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    async fn request(&self, request: Request, deadline: Duration) -> Result<Response, HostError> {
        let (mut stream, _) = connect(&self.endpoint).await?;
        write(&mut stream, &request).await?;
        read(&mut stream, deadline).await?
    }

    pub async fn command(&self, request: CommandRequest) -> Result<CommandReceipt, HostError> {
        let (mut stream, _) = connect(&self.endpoint).await?;
        let id = request.command_id.clone();
        write(&mut stream, &Request::Command { request })
            .await
            .map_err(|error| {
                if error == HostError::FrameTooLarge || error == HostError::InvalidRequest {
                    error
                } else {
                    HostError::OutcomeUnknown
                }
            })?;
        match read::<Result<Response, HostError>>(&mut stream, IO_TIMEOUT)
            .await
            .map_err(|_| HostError::OutcomeUnknown)??
        {
            Response::Receipt { receipt } if receipt.command_id == id => Ok(receipt),
            _ => Err(HostError::OutcomeUnknown),
        }
    }

    pub async fn snapshot(&self, session: &SessionId) -> Result<SessionSnapshot, HostError> {
        match self
            .request(
                Request::Snapshot {
                    session: session.clone(),
                },
                IO_TIMEOUT,
            )
            .await?
        {
            Response::Snapshot { snapshot } if &snapshot.session_id == session => Ok(snapshot),
            _ => Err(HostError::InvalidRequest),
        }
    }

    pub async fn events(
        &self,
        session: &SessionId,
        after: i64,
        limit: u32,
    ) -> Result<Vec<EventEnvelope>, HostError> {
        self.read_events(session, after, limit, false).await
    }

    async fn read_events(
        &self,
        session: &SessionId,
        after: i64,
        limit: u32,
        wait: bool,
    ) -> Result<Vec<EventEnvelope>, HostError> {
        if !valid_event_page(after, limit) {
            return Err(HostError::InvalidRequest);
        }
        match self
            .request(
                Request::Events {
                    session: session.clone(),
                    after,
                    limit,
                    wait,
                },
                WATCH_TIMEOUT + IO_TIMEOUT,
            )
            .await?
        {
            Response::Events { events } if events.len() <= limit as usize => {
                decode_events(events, session, after)
            }
            _ => Err(HostError::InvalidRequest),
        }
    }

    pub fn subscribe(&self, session: &SessionId, after: i64) -> HostSubscription {
        HostSubscription {
            client: self.clone(),
            session: session.clone(),
            after,
            queued: VecDeque::new(),
        }
    }
}

async fn connect(endpoint: &HostEndpoint) -> Result<(UnixStream, Welcome), HostError> {
    let directory = endpoint.directory();
    check_directory(&directory)?;
    let path = endpoint.socket_path();
    let info = fs::symlink_metadata(&path).map_err(|_| HostError::Transport)?;
    if !info.file_type().is_socket() || info.uid() != local_uid() || info.mode() & 0o777 != 0o600 {
        return Err(HostError::Unauthorized);
    }
    let token = read_token(&directory.join("host.auth"))?;
    let mut stream = timeout(IO_TIMEOUT, UnixStream::connect(&path))
        .await
        .map_err(|_| HostError::Timeout)?
        .map_err(|_| HostError::Transport)?;
    local_peer(&stream)?;
    write(
        &mut stream,
        &Hello {
            version: PROTOCOL_VERSION,
            product: endpoint.product.clone(),
            token,
        },
    )
    .await?;
    let welcome = read::<Result<Welcome, HostError>>(&mut stream, IO_TIMEOUT).await??;
    if welcome.version != PROTOCOL_VERSION {
        return Err(HostError::UnsupportedVersion);
    }
    Ok((stream, welcome))
}

pub struct HostSubscription {
    client: HostClient,
    session: SessionId,
    after: i64,
    queued: VecDeque<EventEnvelope>,
}

impl HostSubscription {
    pub fn cursor(&self) -> i64 {
        self.after
    }

    /// A disconnected subscription keeps its last delivered cursor; call again
    /// after reconnecting to the product endpoint.
    pub async fn next(&mut self) -> Result<EventEnvelope, HostError> {
        loop {
            if let Some(event) = self.queued.pop_front() {
                self.after = event.sequence;
                return Ok(event);
            }
            let page = self
                .client
                .read_events(&self.session, self.after, MAX_EVENT_PAGE, true)
                .await;
            let page = match page {
                Err(HostError::FrameTooLarge) => {
                    self.client
                        .read_events(&self.session, self.after, 1, true)
                        .await?
                }
                result => result?,
            };
            self.queued.extend(page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HandshakeOnly;

    #[async_trait::async_trait]
    impl HostHandler for HandshakeOnly {
        async fn command(&self, _: CommandRequest) -> Result<CommandReceipt, HostError> {
            panic!("a handshake must not invoke the handler")
        }
        async fn snapshot(&self, _: &SessionId) -> Result<SessionSnapshot, HostError> {
            panic!("a handshake must not invoke the handler")
        }
        async fn event_rows(
            &self,
            _: &SessionId,
            _: i64,
            _: u32,
        ) -> Result<Vec<EventRecord>, HostError> {
            panic!("a handshake must not invoke the handler")
        }
    }

    #[tokio::test]
    async fn rejects_an_unknown_version_and_another_products_credential() {
        let root = tempfile::tempdir_in("/tmp").unwrap();
        let first = HostEndpoint::new(root.path().to_path_buf(), "first".into()).unwrap();
        let second = HostEndpoint::new(root.path().to_path_buf(), "second".into()).unwrap();
        let a = Host::bind(first.clone(), Arc::new(HandshakeOnly)).unwrap();
        let b = Host::bind(second, Arc::new(HandshakeOnly)).unwrap();
        assert!(matches!(
            Host::bind(first.clone(), Arc::new(HandshakeOnly)),
            Err(HostError::AlreadyRunning)
        ));
        let expected_token = a.token.clone();
        let unrelated_token = b.token.clone();
        let stop = CancellationToken::new();
        let server = tokio::spawn(a.serve(stop.clone()));
        for (version, token, expected) in [
            (
                PROTOCOL_VERSION + 1,
                expected_token,
                HostError::UnsupportedVersion,
            ),
            (PROTOCOL_VERSION, unrelated_token, HostError::Unauthorized),
        ] {
            let mut stream = UnixStream::connect(first.socket_path()).await.unwrap();
            write(
                &mut stream,
                &Hello {
                    version,
                    product: "first".into(),
                    token,
                },
            )
            .await
            .unwrap();
            let actual = read::<Result<Welcome, HostError>>(&mut stream, IO_TIMEOUT)
                .await
                .unwrap();
            assert_eq!(actual.err(), Some(expected));
        }
        let client = HostClient::connect(first).await.unwrap();
        assert!(
            client
                .capabilities()
                .iter()
                .any(|capability| capability == "event_cursor")
        );
        stop.cancel();
        server.await.unwrap().unwrap();
    }
}
