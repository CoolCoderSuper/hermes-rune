use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

use rune::Waker;
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};

const PROTOCOL: &str = "hermes-gateway-v1";

pub enum Event {
    Message(Value),
    Closed(String),
}

pub struct Connection {
    outgoing: Option<Sender<Value>>,
    pub events: Receiver<Event>,
    stopped: Receiver<()>,
}

impl Connection {
    #[cfg(all(test, windows))]
    pub fn for_test() -> (Self, Receiver<Value>) {
        let (outgoing, commands) = mpsc::channel();
        let connection = Self {
            outgoing: Some(outgoing),
            events: mpsc::channel().1,
            stopped: mpsc::channel().1,
        };
        (connection, commands)
    }

    pub fn start(wake: Waker) -> Self {
        let (outgoing, commands) = mpsc::channel();
        let (incoming, events) = mpsc::channel();
        let (done, stopped) = mpsc::channel();
        std::thread::spawn(move || {
            if let Err(error) = dial().and_then(|socket| run(socket, commands, &incoming, &wake)) {
                let _ = incoming.send(Event::Closed(error));
                wake();
            }
            let _ = done.send(());
        });
        Self {
            outgoing: Some(outgoing),
            events,
            stopped,
        }
    }

    pub fn send(&self, message: Value) -> bool {
        self.outgoing
            .as_ref()
            .is_some_and(|outgoing| outgoing.send(message).is_ok())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.outgoing.take();
        // Let an attached socket send its close frame without waiting for a cold gateway launch.
        let _ = self.stopped.recv_timeout(Duration::from_millis(120));
    }
}

fn attach(program: &OsStr) -> io::Result<Output> {
    let mut command = Command::new(program);
    if let Some(profile) = std::env::var_os("HERMES_PROFILE").filter(|p| !p.is_empty()) {
        command.arg("--profile").arg(profile);
    }
    // A newly started gateway should inherit a general-purpose working directory.
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
        .args(["gateway", "attach", "--start", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
}

fn attach_gateway() -> io::Result<Output> {
    if let Some(program) = std::env::var_os("HERMES_BIN").filter(|value| !value.is_empty()) {
        return attach(&program);
    }
    let result = attach(OsStr::new("hermes"));
    #[cfg(windows)]
    if result
        .as_ref()
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        use std::path::PathBuf;

        // Explorer can retain a PATH from before the Windows Hermes installer added its launcher.
        let homes = [
            std::env::var_os("HERMES_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
            std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("hermes")),
        ];
        if let Some(launcher) = homes
            .into_iter()
            .flatten()
            .map(|home| home.join("bin").join("hermes.exe"))
            .find(|launcher| launcher.is_absolute() && launcher.is_file())
        {
            return attach(launcher.as_os_str());
        }
    }
    result
}

fn dial() -> Result<WebSocket<TcpStream>, String> {
    let output = attach_gateway().map_err(|error| match error.kind() {
        ErrorKind::NotFound => {
            "Could not find Hermes. Install Hermes or set HERMES_BIN to its executable.".into()
        }
        _ => format!("Could not run Hermes. {error}"),
    })?;
    let descriptor: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Hermes did not return a gateway address. Open Hermes Desktop and retry.")?;
    if !output.status.success() {
        return Err(
            "Hermes could not attach to the local gateway. Open Hermes Desktop and retry.".into(),
        );
    }
    let mut request = text(&descriptor, "url")
        .into_client_request()
        .map_err(|_| "Hermes supplied an invalid gateway address.")?;
    let address = request.uri();
    let host: IpAddr = address
        .host()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .parse()
        .map_err(|_| "Hermes Desktop needs a loopback gateway address.")?;
    if !host.is_loopback()
        || address.scheme_str() != Some("ws")
        || address
            .path_and_query()
            .is_none_or(|p| p.as_str() != "/api/ws")
        || address
            .authority()
            .is_some_and(|authority| authority.as_str().contains('@'))
    {
        return Err("Hermes Desktop needs a local WebSocket gateway address.".into());
    }
    let port = address
        .port_u16()
        .ok_or("Hermes supplied a gateway address without a port.")?;
    let ticket = text(&descriptor, "ticket");
    if ticket.is_empty() || text(&descriptor, "protocol") != PROTOCOL {
        return Err("Hermes did not issue a compatible gateway ticket.".into());
    }
    let protocols = format!("{PROTOCOL}, hermes-gateway-ticket.{ticket}")
        .parse()
        .map_err(|_| "Hermes issued an invalid gateway ticket.")?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", protocols);
    let stream = TcpStream::connect_timeout(&SocketAddr::new(host, port), Duration::from_secs(5))
        .map_err(|_| "Could not reach the local Hermes gateway.")?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|_| "Could not set up the gateway socket.")?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| "Could not set up the gateway socket.")?;
    let _ = stream.set_nodelay(true);
    let (mut socket, response) = tungstenite::client(request, stream)
        .map_err(|_| "The local Hermes gateway declined the WebSocket connection.")?;
    if response
        .headers()
        .get("Sec-WebSocket-Protocol")
        .is_none_or(|protocol| protocol != PROTOCOL)
    {
        return Err("The local Hermes gateway negotiated an unsupported protocol.".into());
    }
    socket
        .get_mut()
        .set_read_timeout(Some(Duration::from_millis(30)))
        .map_err(|_| "Could not set the gateway socket timeout.")?;
    Ok(socket)
}

fn run(
    mut socket: WebSocket<TcpStream>,
    commands: Receiver<Value>,
    incoming: &Sender<Event>,
    wake: &Waker,
) -> Result<(), String> {
    let disconnected = || {
        "The Hermes gateway disconnected. Reconnect to check the chat before sending again."
            .to_owned()
    };
    loop {
        for _ in 0..64 {
            match commands.try_recv() {
                Ok(message) => socket
                    .send(Message::text(message.to_string()))
                    .map_err(|_| disconnected())?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    return Ok(());
                }
            }
        }
        match socket.read() {
            Ok(Message::Text(message)) => {
                if let Ok(message) = serde_json::from_str(message.as_str()) {
                    if incoming.send(Event::Message(message)).is_err() {
                        return Ok(());
                    }
                    wake();
                }
            }
            Ok(Message::Ping(_)) => socket.flush().map_err(|_| disconnected())?,
            Ok(Message::Close(_)) => return Err(disconnected()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Err(disconnected()),
        }
    }
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
