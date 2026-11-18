//! Unix-socket transport (plus a development-only TCP transport).

// On a non-unix host without `dev-tcp` there is no usable transport at all.
#![cfg_attr(not(any(unix, feature = "dev-tcp")), allow(dead_code, unused_variables))]

use std::future::Future;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};
use xp_core::{Error, Result};

use crate::frame::{read_frame, write_frame};
use crate::ops::{
    AiRequest, AiResponse, BackupRequest, BackupResponse, CertRequest, CertResponse, CloudflareRequest, CloudflareResponse, CronRequest,
    CronResponse, DbRequest, DbResponse, DeployRequest, DeployResponse, DnsRequest, DnsResponse, DockerRequest, DockerResponse,
    FirewallRequest, FirewallResponse, FsRequest, FsResponse, LogRequest, LogResponse, ResticRequest, ResticResponse, SecurityRequest,
    SecurityResponse, StackRequest, StackResponse, UpdateRequest, UpdateResponse, WpRequest, WpResponse,
};
use crate::proto::{
    HostInfo, Request, Response, ServiceAction, ServiceRequest, ServiceStatus, ServiceUnit, SiteRequest, SiteResponse, WebServerRequest,
    WebServerResponse,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Unix(PathBuf),
    #[cfg(feature = "dev-tcp")]
    Tcp(std::net::SocketAddr),
}

impl FromStr for Endpoint {
    type Err = Error;

    /// `unix:/run/extrapanel/agent.sock` or (dev builds) `tcp:127.0.0.1:18444`.
    fn from_str(s: &str) -> Result<Self> {
        if let Some(path) = s.strip_prefix("unix:") {
            return Ok(Self::Unix(path.into()));
        }
        #[cfg(feature = "dev-tcp")]
        if let Some(addr) = s.strip_prefix("tcp:") {
            let addr: std::net::SocketAddr = addr.parse().map_err(|e| Error::invalid(format!("agent endpoint: {e}")))?;
            if !addr.ip().is_loopback() {
                return Err(Error::invalid("agent endpoint: tcp is only allowed on loopback"));
            }
            return Ok(Self::Tcp(addr));
        }
        Err(Error::invalid(format!("agent endpoint '{s}': expected unix:<path>")))
    }
}

/// Identity of the process on the other end of a connection.
#[derive(Debug, Clone, Copy, Default)]
pub struct Peer {
    pub uid: Option<u32>,
    pub pid: Option<i32>,
}

#[async_trait]
pub trait Handler: Send + Sync + 'static {
    async fn handle(&self, peer: &Peer, request: Request) -> Response;
}

#[derive(Debug, Clone, Default)]
pub struct ServerOptions {
    /// uids allowed to talk to the agent besides root (the panel's user).
    pub allowed_uids: Vec<u32>,
    /// Group that gets rw access to the socket (the panel's group).
    pub socket_group: Option<String>,
}

// ---- client ---------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Client {
    endpoint: Endpoint,
    timeout: Duration,
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        Self { endpoint, timeout: Duration::from_secs(120) }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// One request, one response. Agent-side errors become `Err`.
    pub async fn call(&self, request: Request) -> Result<Response> {
        let fut = async {
            match &self.endpoint {
                Endpoint::Unix(path) => {
                    #[cfg(unix)]
                    {
                        let mut s = tokio::net::UnixStream::connect(path).await.map_err(|e| unavailable(path.display(), e))?;
                        exchange(&mut s, &request).await
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = path;
                        Err(Error::Unavailable("unix sockets are not supported on this platform".into()))
                    }
                }
                #[cfg(feature = "dev-tcp")]
                Endpoint::Tcp(addr) => {
                    let mut s = tokio::net::TcpStream::connect(addr).await.map_err(|e| unavailable(addr, e))?;
                    exchange(&mut s, &request).await
                }
            }
        };
        let response =
            tokio::time::timeout(self.timeout, fut).await.map_err(|_| Error::Unavailable("agent did not answer in time".into()))??;
        match response {
            Response::Error(body) => Err(body.into()),
            other => Ok(other),
        }
    }

    pub async fn ping(&self) -> Result<(u32, String)> {
        match self.call(Request::Ping).await? {
            Response::Pong { protocol, version } => Ok((protocol, version)),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn host_info(&self) -> Result<HostInfo> {
        match self.call(Request::HostInfo).await? {
            Response::HostInfo(info) => Ok(info),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn service(&self, unit: ServiceUnit, action: ServiceAction) -> Result<ServiceStatus> {
        match self.call(Request::Service(ServiceRequest { unit, action })).await? {
            Response::Service(status) => Ok(status),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn site(&self, request: SiteRequest) -> Result<SiteResponse> {
        match self.call(Request::Site(request)).await? {
            Response::Site(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    /// A longer deadline for slow operations such as package installs.
    pub fn slow(&self, secs: u64) -> Self {
        self.clone().with_timeout(Duration::from_secs(secs))
    }

    pub async fn stack(&self, request: StackRequest) -> Result<StackResponse> {
        match self.call(Request::Stack(request)).await? {
            Response::Stack(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn cert(&self, request: CertRequest) -> Result<CertResponse> {
        match self.call(Request::Cert(request)).await? {
            Response::Cert(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn database(&self, request: DbRequest) -> Result<DbResponse> {
        match self.call(Request::Database(request)).await? {
            Response::Database(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn files(&self, request: FsRequest) -> Result<FsResponse> {
        match self.call(Request::Files(request)).await? {
            Response::Files(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn cron(&self, request: CronRequest) -> Result<CronResponse> {
        match self.call(Request::Cron(request)).await? {
            Response::Cron(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn logs(&self, request: LogRequest) -> Result<LogResponse> {
        match self.call(Request::Logs(request)).await? {
            Response::Logs(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn firewall(&self, request: FirewallRequest) -> Result<FirewallResponse> {
        match self.call(Request::Firewall(request)).await? {
            Response::Firewall(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn wordpress(&self, request: WpRequest) -> Result<WpResponse> {
        match self.call(Request::Wordpress(request)).await? {
            Response::Wordpress(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn ai(&self, request: AiRequest) -> Result<AiResponse> {
        match self.call(Request::Ai(request)).await? {
            Response::Ai(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn update(&self, request: UpdateRequest) -> Result<UpdateResponse> {
        match self.call(Request::Update(request)).await? {
            Response::Update(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn restic(&self, request: ResticRequest) -> Result<ResticResponse> {
        match self.call(Request::Restic(request)).await? {
            Response::Restic(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn cloudflare(&self, request: CloudflareRequest) -> Result<CloudflareResponse> {
        match self.call(Request::Cloudflare(request)).await? {
            Response::Cloudflare(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn dns(&self, request: DnsRequest) -> Result<DnsResponse> {
        match self.call(Request::Dns(request)).await? {
            Response::Dns(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn docker(&self, request: DockerRequest) -> Result<DockerResponse> {
        match self.call(Request::Docker(request)).await? {
            Response::Docker(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn security(&self, request: SecurityRequest) -> Result<SecurityResponse> {
        match self.call(Request::Security(request)).await? {
            Response::Security(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn deploy(&self, request: DeployRequest) -> Result<DeployResponse> {
        match self.call(Request::Deploy(request)).await? {
            Response::Deploy(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn backup(&self, request: BackupRequest) -> Result<BackupResponse> {
        match self.call(Request::Backup(request)).await? {
            Response::Backup(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }

    pub async fn webserver(&self, request: WebServerRequest) -> Result<WebServerResponse> {
        match self.call(Request::WebServer(request)).await? {
            Response::WebServer(r) => Ok(r),
            other => Err(unexpected(&other)),
        }
    }
}

fn unavailable(target: impl std::fmt::Display, e: std::io::Error) -> Error {
    Error::Unavailable(format!("cannot reach agent at {target}: {e}"))
}

fn unexpected(r: &Response) -> Error {
    Error::Internal(format!("unexpected agent response: {r:?}"))
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, request: &Request) -> Result<Response> {
    write_frame(s, request).await?;
    read_frame(s).await?.ok_or_else(|| Error::Unavailable("agent closed the connection".into()))
}

// ---- server ---------------------------------------------------------------

/// Serves `handler` on `endpoint` until `shutdown` resolves.
pub async fn serve(endpoint: &Endpoint, handler: Arc<dyn Handler>, opts: ServerOptions, shutdown: impl Future<Output = ()>) -> Result<()> {
    tokio::pin!(shutdown);
    match endpoint {
        Endpoint::Unix(path) => {
            #[cfg(unix)]
            {
                let listener = bind_unix(path, &opts)?;
                tracing::info!(socket = %path.display(), "agent listening");
                loop {
                    tokio::select! {
                        _ = &mut shutdown => break,
                        accepted = listener.accept() => {
                            let (stream, _) = accepted?;
                            let peer = stream.peer_cred().map(|c| Peer { uid: Some(c.uid()), pid: c.pid() }).unwrap_or_default();
                            if !peer_allowed(&peer, &opts) {
                                tracing::warn!(?peer, "rejected connection from unauthorised peer");
                                continue;
                            }
                            tokio::spawn(connection(stream, peer, handler.clone()));
                        }
                    }
                }
                let _ = std::fs::remove_file(path);
                Ok(())
            }
            #[cfg(not(unix))]
            {
                let _ = (path, handler, opts);
                Err(Error::Unavailable("unix sockets are not supported on this platform".into()))
            }
        }
        #[cfg(feature = "dev-tcp")]
        Endpoint::Tcp(addr) => {
            let listener = tokio::net::TcpListener::bind(addr).await?;
            tracing::warn!(%addr, "agent listening on TCP (development transport, no peer authentication)");
            loop {
                tokio::select! {
                    _ = &mut shutdown => break,
                    accepted = listener.accept() => {
                        let (stream, _) = accepted?;
                        tokio::spawn(connection(stream, Peer::default(), handler.clone()));
                    }
                }
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
fn peer_allowed(peer: &Peer, opts: &ServerOptions) -> bool {
    match peer.uid {
        Some(0) => true,
        Some(uid) => opts.allowed_uids.contains(&uid),
        None => false,
    }
}

#[cfg(unix)]
fn bind_unix(path: &std::path::Path, opts: &ServerOptions) -> Result<tokio::net::UnixListener> {
    use std::os::unix::fs::{PermissionsExt, chown};

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    // root:<group> 0660 — only root and the panel's group may connect.
    let gid = match &opts.socket_group {
        Some(name) => Some(lookup_gid(name).ok_or_else(|| Error::Internal(format!("group '{name}' not found")))?),
        None => None,
    };
    chown(path, None, gid)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(if gid.is_some() { 0o660 } else { 0o600 }))?;
    Ok(listener)
}

#[cfg(unix)]
fn lookup_gid(group: &str) -> Option<u32> {
    let text = std::fs::read_to_string("/etc/group").ok()?;
    text.lines().find_map(|line| {
        let mut f = line.split(':');
        (f.next()? == group).then(|| f.nth(1)?.parse().ok()).flatten()
    })
}

async fn connection<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, peer: Peer, handler: Arc<dyn Handler>) {
    loop {
        let request: Request = match read_frame(&mut stream).await {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(e) => {
                // Malformed or oversized request: answer once, then drop the connection.
                let _ = write_frame(&mut stream, &Response::Error(e.to_body())).await;
                return;
            }
        };
        let response = handler.handle(&peer, request).await;
        if write_frame(&mut stream, &response).await.is_err() {
            return;
        }
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use xp_core::ErrorBody;

    struct Whoami;

    #[async_trait]
    impl Handler for Whoami {
        async fn handle(&self, peer: &Peer, request: Request) -> Response {
            match request {
                Request::Ping => {
                    Response::Pong { protocol: crate::PROTOCOL_VERSION, version: format!("uid={}", peer.uid.unwrap_or(u32::MAX)) }
                }
                _ => Response::Error(ErrorBody { code: "forbidden".into(), message: "nope".into() }),
            }
        }
    }

    /// Starts a server on a fresh socket; returns the endpoint and a stop handle.
    async fn start(opts: ServerOptions) -> (Endpoint, PathBuf, tokio::sync::oneshot::Sender<()>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run").join("agent.sock");
        let endpoint = Endpoint::Unix(path.clone());
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let ep = endpoint.clone();
        tokio::spawn(async move {
            let _ = serve(&ep, Arc::new(Whoami), opts, async {
                let _ = stop_rx.await;
            })
            .await;
        });
        for _ in 0..50 {
            if path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (endpoint, path, stop_tx, dir)
    }

    fn my_uid() -> u32 {
        // the owner of /proc/self is this process's effective uid
        std::fs::metadata("/proc/self").unwrap().uid()
    }

    #[tokio::test]
    async fn allowed_uid_connects_and_the_socket_is_private() {
        let me = my_uid();
        let (endpoint, path, stop, _dir) = start(ServerOptions { allowed_uids: vec![me], socket_group: None }).await;

        let (_, version) = Client::new(endpoint).ping().await.unwrap();
        assert_eq!(version, format!("uid={me}"), "the server sees the peer's real uid");
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600, "no group configured: owner only");
        let _ = stop.send(());
    }

    #[tokio::test]
    async fn peers_that_are_neither_root_nor_allowed_are_dropped() {
        if my_uid() == 0 {
            return; // root is always allowed; nothing to prove
        }
        let (endpoint, _path, stop, _dir) = start(ServerOptions::default()).await;
        let err = Client::new(endpoint).with_timeout(Duration::from_secs(2)).ping().await.unwrap_err();
        assert!(matches!(err, Error::Unavailable(_)), "{err:?}");
        let _ = stop.send(());
    }
}

#[cfg(all(test, feature = "dev-tcp"))]
mod tests {
    use super::*;
    use xp_core::ErrorBody;

    struct Echo;

    #[async_trait]
    impl Handler for Echo {
        async fn handle(&self, _peer: &Peer, request: Request) -> Response {
            match request {
                Request::Ping => Response::Pong { protocol: crate::PROTOCOL_VERSION, version: "test".into() },
                _ => Response::Error(ErrorBody { code: "forbidden".into(), message: "nope".into() }),
            }
        }
    }

    #[tokio::test]
    async fn client_server_round_trip() {
        // reserve a free loopback port
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let endpoint: Endpoint = format!("tcp:127.0.0.1:{port}").parse().unwrap();

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let ep = endpoint.clone();
        let server = tokio::spawn(async move {
            serve(&ep, Arc::new(Echo), ServerOptions::default(), async {
                let _ = stop_rx.await;
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let client = Client::new(endpoint);
        assert_eq!(client.ping().await.unwrap(), (crate::PROTOCOL_VERSION, "test".to_string()));
        let err = client.host_info().await.unwrap_err();
        assert!(matches!(err, Error::Forbidden(_)), "agent errors keep their code: {err:?}");

        stop_tx.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    #[test]
    fn endpoint_parsing() {
        assert!("unix:/run/x.sock".parse::<Endpoint>().is_ok());
        assert!("tcp:127.0.0.1:1".parse::<Endpoint>().is_ok());
        assert!("tcp:0.0.0.0:1".parse::<Endpoint>().is_err(), "non-loopback tcp");
        assert!("http://x".parse::<Endpoint>().is_err());
    }
}
